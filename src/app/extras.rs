//! The browser's look and workflow extras: theme, settings window, shortcuts and their cheat sheet, favourites, multi-select
//! with batch export, recent folders and saved searches.

use super::*;
use crate::settings::{self, GridBackground, SavedSearch, Settings};
use eframe::egui::{Key, Modifiers};
use std::collections::BTreeSet;

/// A theme colour (`[r, g, b, a]`) as egui sees it.
pub(crate) fn col(c: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}

/// A theme colour without its alpha channel.
pub(crate) fn col3(c: [u8; 4]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

/// A plain RGB colour.
pub(crate) fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

/// Applies a theme: the appearance's base visuals, every semantic role, thicker strokes in high contrast, and the UI scale.
pub(super) fn apply_theme(ctx: &egui::Context, s: &Settings, theme: &crate::theme::Theme) {
    use crate::theme::Appearance;
    let c = &theme.colors;
    let mut v = if theme.appearance == Appearance::Dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.selection.bg_fill = col(c.selection);
    v.selection.stroke = egui::Stroke::new(1.0, col3(c.accent));
    v.hyperlink_color = col3(c.hyperlink);
    v.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, col3(c.hover_stroke));
    v.widgets.active.bg_stroke = egui::Stroke::new(1.0, col3(c.accent));
    v.window_fill = col(c.window_fill);
    v.panel_fill = col(c.panel_fill);
    v.extreme_bg_color = col(c.extreme_bg);
    v.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, col(c.text));
    if theme.high_contrast {
        // every widget and window gets a real edge, and the selection fill is solid, so shapes stay legible at a glance
        let edge = col([c.text[0], c.text[1], c.text[2], 150]);
        v.window_stroke = egui::Stroke::new(2.0, edge);
        v.widgets.noninteractive.bg_stroke = egui::Stroke::new(2.0, col([c.text[0], c.text[1], c.text[2], 110]));
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.bg_stroke = egui::Stroke::new(2.0, edge);
            w.fg_stroke.width = (w.fg_stroke.width * 2.0).max(1.4);
        }
        v.selection.bg_fill = col([c.accent[0], c.accent[1], c.accent[2], c.selection[3].max(170)]);
    }
    ctx.set_visuals(v);
    ctx.set_zoom_factor(s.ui_scale);
}

/// A floater window centred on the interface, so it never opens half off-screen or behind the main window.
pub(crate) fn floater<'a>(ctx: &egui::Context, title: &'static str, open: &'a mut bool) -> egui::Window<'a> {
    let pos = ctx.content_rect().center() - egui::vec2(210.0, 170.0);
    egui::Window::new(title).open(open).default_pos(pos).collapsible(false)
}

/// The glyph and a label, separated by two spaces.
pub(crate) fn icon_label_text(icon: crate::theme::Icon, text: &str, icons: &crate::theme::IconMap) -> String {
    let glyph = icon.ch(icons);
    if text.is_empty() { glyph.to_string() } else { format!("{glyph}  {text}") }
}

/// A label with `icon` before its text.
pub(crate) fn icon_label(ui: &mut egui::Ui, icon: crate::theme::Icon, text: &str, icons: &crate::theme::IconMap) -> egui::Response {
    ui.label(icon_label_text(icon, text, icons))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BatchKind {
    /// PNG, TGA or TIFF, with the normal-map repair of the settings.
    Image(crate::imgexport::ImageFormat, crate::imgexport::NormalFix),
    Dds,
    Iwi,
}

struct BatchItem {
    name: String,
    provider: Arc<dyn Provider>,
    key: String,
}

pub(super) fn file_safe(name: &str) -> String {
    name.chars().map(|c| if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() { '_' } else { c }).collect()
}

/// One marker role row: a colour swatch and a button that drops the override.
fn marker_color_row(ui: &mut egui::Ui, over: &mut crate::theme::MarkerOverrides, theme: &crate::theme::MarkerColors, name: &str, label: &str) {
    let current = over.colors.get(name).copied().or_else(|| theme.role(name)).unwrap_or([255, 255, 255, 255]);
    ui.horizontal(|ui| {
        ui.label(label);
        let mut rgb = [current[0], current[1], current[2]];
        if ui.color_edit_button_srgb(&mut rgb).changed() {
            over.colors.insert(name.to_string(), [rgb[0], rgb[1], rgb[2], current[3]]);
        }
        if over.colors.contains_key(name) && ui.small_button("↺").on_hover_text("Use the theme's colour").clicked() {
            over.colors.remove(name);
        }
    });
}

/// Writes every item into `dir` in the chosen form and returns a one-line summary.
/// Like [`run_batch_marked`], for the summary alone.
#[cfg(test)]
fn run_batch(kind: BatchKind, items: Vec<BatchItem>, dir: PathBuf) -> String {
    run_batch_marked(kind, items, dir, None).0
}

/// Writes every item into `dir` in the chosen form: a one-line summary, and per image whether it was written.
fn run_batch_marked(
    kind: BatchKind,
    items: Vec<BatchItem>,
    dir: PathBuf,
    job: Option<&super::jobs::JobHandle>,
) -> (String, Vec<(String, bool)>) {
    let (mut ok, mut failed, mut first_error) = (0usize, 0usize, String::new());
    let mut marks = Vec::new();
    let total = items.len();
    if let Some(j) = job {
        j.set_progress(0, total);
    }
    for (idx, it) in items.into_iter().enumerate() {
        if let Some(j) = job {
            j.set_detail(&it.name);
        }
        let result: Result<()> = (|| {
            let data = it.provider.read(&it.key)?;
            let stem = file_safe(&it.name);
            match kind {
                BatchKind::Iwi => std::fs::write(dir.join(format!("{stem}.iwi")), &data)?,
                BatchKind::Dds => std::fs::write(dir.join(format!("{stem}.dds")), convert::iwi_to_dds(&data)?)?,
                BatchKind::Image(format, fix) => {
                    let h = Header::parse(&data)?;
                    let l = iwi::decode_level(&data, &h, 0)?;
                    let normal = crate::imgexport::looks_like_normal_map(&it.name, h.is_normal_map());
                    crate::imgexport::write_face(&dir.join(format!("{stem}.{}", format.extension())), &l, 0, format, normal, fix)?;
                }
            }
            Ok(())
        })();
        marks.push((it.name.clone(), result.is_ok()));
        if let Some(j) = job {
            j.set_progress(idx + 1, total);
        }
        match result {
            Ok(()) => ok += 1,
            Err(e) => {
                failed += 1;
                if first_error.is_empty() {
                    first_error = format!("{}: {e:#}", it.name);
                }
            }
        }
    }
    let summary = if failed == 0 { format!("Wrote {ok} file(s) to {}", dir.display()) } else { format!("Wrote {ok} file(s) to {}, {failed} failed (first: {first_error})", dir.display()) };
    (summary, marks)
}

impl App {
    pub(super) fn save_settings(&self) {
        // test captures must not rewrite the user's settings
        if self.capture.is_some() {
            return;
        }
        if let Some(p) = settings::config_path() {
            let _ = self.settings.save(&p);
        }
    }

    /// Loads the active theme (a built-in or `<config_dir>/themes/<name>.json`), merges the INI colour overrides,
    /// stores it and applies it. Warnings go to the Log window.
    pub(super) fn discover_theme_choices() -> Vec<(String, String)> {
        let mut themes: Vec<(String, String)> = crate::theme::BUILTIN_THEMES
            .iter()
            .map(|(n, l)| ((*n).to_string(), (*l).to_string()))
            .collect();
        if let Some(dir) = crate::theme::themes_dir() {
            for (name, _) in crate::theme::Theme::discover(&dir) {
                if !themes.iter().any(|(n, _)| n.eq_ignore_ascii_case(&name)) {
                    themes.push((name.clone(), name));
                }
            }
        }
        themes
    }

    pub(super) fn refresh_theme(&mut self) {
        self.discovered_themes = Self::discover_theme_choices();
        let (base, warnings) = crate::theme::load_active(&self.settings);
        self.theme = crate::theme::effective_theme(&base, self.settings.accent_override.then_some(self.settings.accent), &self.settings.marker_overrides);
        self.render_chrome = crate::viewer::RenderChrome::from_theme(&self.theme);
        for w in &warnings {
            crate::log::log(format!("theme: {w}"));
        }
        self.theme_warnings = warnings;
        self.restyle();
        for w in self.theme_warnings.clone() {
            self.toast(super::ToastKind::Warn, w);
        }
        self.mapview.refresh_colors(&self.theme);
    }

    /// Shows a short message above the status bar (Ok and Warn expire, errors wait to be dismissed).
    pub(super) fn toast(&mut self, kind: super::ToastKind, msg: impl Into<String>) {
        let msg = msg.into();
        if msg.is_empty() || self.toasts.iter().any(|t| t.msg == msg) {
            return;
        }
        self.toasts.push(super::Toast { msg, kind, born: std::time::Instant::now() });
        if self.toasts.len() > 6 {
            self.toasts.remove(0);
        }
    }

    /// Draws and expires the toasts.
    pub(super) fn toasts_ui(&mut self, ctx: &egui::Context) {
        use super::ToastKind;
        let now = std::time::Instant::now();
        self.toasts.retain(|t| match t.kind {
            ToastKind::Ok => now.duration_since(t.born).as_secs_f32() < 5.0,
            ToastKind::Warn => now.duration_since(t.born).as_secs_f32() < 10.0,
            ToastKind::Error => true,
        });
        if self.toasts.is_empty() {
            return;
        }
        let colors = self.theme.colors.clone();
        let icons = self.theme.icons.clone();
        let mut dismiss: Option<usize> = None;
        egui::Area::new(egui::Id::unique("toasts")).anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-12.0, -30.0)).order(egui::Order::Foreground).show(ctx, |ui| {
            ui.set_max_width(560.0);
            ui.vertical(|ui| {
                for (i, t) in self.toasts.iter().enumerate() {
                    let (bg, icon) = match t.kind {
                        ToastKind::Ok => (colors.toast_ok, crate::theme::Icon::Info),
                        ToastKind::Warn => (colors.toast_warn, crate::theme::Icon::Warning),
                        ToastKind::Error => (colors.toast_error, crate::theme::Icon::Error),
                    };
                    let border = [colors.text[0], colors.text[1], colors.text[2], 60];
                    egui::Frame::new()
                        .fill(col(bg))
                        .stroke(egui::Stroke::new(1.0, col(border)))
                        .corner_radius(6)
                        .inner_margin(8)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(icon.ch(&icons).to_string()).color(col(colors.text)));
                                ui.label(egui::RichText::new(&t.msg).color(col(colors.text)));
                                if ui.small_button(crate::theme::Icon::Close.ch(&icons).to_string()).clicked() {
                                    dismiss = Some(i);
                                }
                            });
                        });
                }
            });
        });
        if let Some(i) = dismiss {
            self.toasts.remove(i);
        }
    }

    /// Applies the theme already in `self.theme`.
    pub(super) fn restyle(&mut self) {
        apply_theme(&self.ctx, &self.settings, &self.theme);
        self.render_chrome = crate::viewer::RenderChrome::from_theme(&self.theme);
        self.models.set_theme(&self.theme);
        self.mapview.set_theme(&self.theme);
        self.effects.set_chrome(&self.render_chrome);
    }

    fn accent(&self) -> Color32 {
        let a = self.settings.accent;
        Color32::from_rgb(a[0], a[1], a[2])
    }

    /// The images the batch actions work on: the multi-selection, or the single selected image.
    pub(super) fn batch_set(&self) -> Vec<usize> {
        if !self.multi.is_empty() {
            self.multi.iter().copied().collect()
        } else {
            self.selected.into_iter().collect()
        }
    }

    pub(super) fn toggle_favourites(&mut self) {
        let Some(cat) = self.catalog.clone() else { return };
        let set = self.batch_set();
        if set.is_empty() {
            return;
        }
        // all favourites already -> clear them all; otherwise make them all favourites
        let all = set.iter().all(|&i| self.settings.is_favourite(&cat.entries[i].name));
        for &i in &set {
            let name = &cat.entries[i].name;
            if self.settings.is_favourite(name) == all {
                self.settings.toggle_favourite(name);
            }
        }
        self.after_favourites_changed();
    }

    pub(super) fn after_favourites_changed(&mut self) {
        if self.filters.favourites {
            self.applied = None;
        }
        self.save_settings();
    }

    fn best_variant<'a>(entry: &'a source::ImageEntry) -> Option<&'a source::Variant> {
        entry.variants.iter().filter(|v| v.header.is_some()).max_by_key(|v| v.header.as_ref().map_or(0, |h| h.width as u64 * h.height as u64))
    }

    fn batch_items(&self, cat: &Catalog) -> Vec<BatchItem> {
        self.batch_set()
            .into_iter()
            .filter_map(|ei| {
                let e = &cat.entries[ei];
                let v = Self::best_variant(e)?;
                Some(BatchItem { name: e.name.clone(), provider: Arc::clone(&cat.providers[v.provider]), key: v.key.clone() })
            })
            .collect()
    }

    pub(super) fn start_batch(&mut self, kind: BatchKind) {
        let Some(cat) = self.catalog.clone() else { return };
        let items = self.batch_items(&cat);
        if items.is_empty() {
            return;
        }
        let Some(base) = rfd::FileDialog::new().set_title("Folder for the files (a named folder is created inside)").pick_folder() else { return };
        let dir = crate::export::named_dir(&base, &if items.len() == 1 { items[0].name.clone() } else { "images".to_string() });
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        self.batch_message = Some(format!("Writing {} file(s) ...", items.len()));
        self.batch_dir = Some(dir.clone());
        let job = self.jobs.start(format!("Exporting {} image(s)", items.len()));
        std::thread::spawn(move || {
            let _ = tx.send(run_batch_marked(kind, items, dir, Some(&job)));
            ctx.request_repaint();
        });
        self.batch_rx = Some(rx);
    }

    pub(super) fn poll_batch(&mut self) {
        if let Some(rx) = &self.batch_rx {
            if let Ok((m, marks)) = rx.try_recv() {
                crate::log::log(&m);
                let failed = marks.iter().any(|(_, ok)| !ok);
                self.image_marks.extend(marks);
                self.batch_message = Some(m.clone());
                self.toast(if failed { super::ToastKind::Warn } else { super::ToastKind::Ok }, m);
                self.batch_rx = None;
            }
        }
    }

    /// The bar above the grid: what is selected and what can be done with it.
    pub(super) fn batch_bar(&mut self, ui: &mut egui::Ui, cat: &Arc<Catalog>) {
        let set = self.batch_set();
        if set.is_empty() && self.batch_message.is_none() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if !set.is_empty() {
                ui.label(egui::RichText::new(format!("{} selected", set.len())).strong().color(self.accent()));
                if ui.button("Add to IWD").clicked() {
                    let entries: Vec<iwd::Entry> = set.iter().filter_map(|&i| self.pack_entry(cat, i, None)).collect();
                    self.iwd.add(entries);
                }
                let (format, fix) = (self.settings.image_format, self.settings.normal_fix);
                if ui.button(format!("Export {}…", format.label())).on_hover_text("The format and the normal map repair are in Settings").clicked() {
                    self.start_batch(BatchKind::Image(format, fix));
                }
                if ui.button("Export DDS…").clicked() {
                    self.start_batch(BatchKind::Dds);
                }
                if ui.button("Save IWI…").clicked() {
                    self.start_batch(BatchKind::Iwi);
                }
                let all_fav = set.iter().all(|&i| self.settings.is_favourite(&cat.entries[i].name));
                if ui.button(if all_fav { "Unfavourite" } else { "Favourite" }).clicked() {
                    self.toggle_favourites();
                }
                if ui.button("Copy names").clicked() {
                    ui.ctx().copy_text(set.iter().map(|&i| cat.entries[i].name.clone()).collect::<Vec<_>>().join("\n"));
                }
                if !self.multi.is_empty() && ui.button("Clear").clicked() {
                    self.multi.clear();
                }
            }
            if let Some(m) = &self.batch_message {
                ui.weak(m);
                if self.batch_rx.is_none() {
                    if let Some(d) = self.batch_dir.clone() {
                        if ui.small_button("Open folder").clicked() {
                            super::workflow::reveal(&d);
                        }
                    }
                }
            }
        });
        ui.separator();
    }

    // ---- saved searches -------------------------------------------------------------------------------------

    fn current_search(&self, name: &str) -> SavedSearch {
        let f = &self.filters;
        SavedSearch { name: name.to_string(), text: f.text.clone(), format: f.format.map(|x| x.code()), map: f.map.map(|m| (m == MapType::Cube) as u8), alpha: f.alpha, dupes: f.dupes, favourites: f.favourites }
    }

    fn apply_search(&mut self, s: &SavedSearch) {
        self.filters = Filters {
            text: s.text.clone(),
            format: s.format.and_then(Format::from_code),
            map: s.map.map(|m| if m == 1 { MapType::Cube } else { MapType::Tex2D }),
            provider: None,
            alpha: s.alpha,
            dupes: s.dupes,
            favourites: s.favourites,
        };
    }

    /// The "Saved" menu of the filter bar.
    pub(super) fn saved_searches_ui(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("Saved", |ui| {
            let list = self.settings.searches.clone();
            if list.is_empty() {
                ui.weak("no saved searches yet");
            }
            for s in &list {
                ui.horizontal(|ui| {
                    if ui.button(&s.name).clicked() {
                        self.apply_search(s);
                        ui.close();
                    }
                    if ui.small_button("Delete").on_hover_text("Delete this saved search").clicked() {
                        self.settings.searches.retain(|x| x.name != s.name);
                        self.save_settings();
                    }
                });
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.save_search_name).hint_text("name").desired_width(120.0));
                let name = self.save_search_name.trim().to_string();
                if ui.add_enabled(!name.is_empty(), egui::Button::new("Save current")).clicked() {
                    let s = self.current_search(&name);
                    self.settings.save_search(s);
                    self.save_settings();
                    self.save_search_name.clear();
                    ui.close();
                }
            });
        });
    }

    // ---- windows --------------------------------------------------------------------------------------------

    pub(super) fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let mut open = true;
        let before = self.settings.clone();
        let appearance = self.theme.appearance;
        let active_is_hc = self.theme.high_contrast;
        let mut theme_names: Vec<(String, String)> = crate::theme::BUILTIN_THEMES.iter().map(|(n, l)| (*n, *l)).map(|(n, l)| (n.to_string(), l.to_string())).collect();
        if let Some(dir) = crate::theme::themes_dir() {
            for (name, _) in crate::theme::Theme::discover(&dir) {
                if !theme_names.iter().any(|(n, _)| n.eq_ignore_ascii_case(&name)) {
                    theme_names.push((name.clone(), name));
                }
            }
        }
        let mut theme_label = self.theme.name.clone();
        let mut open_themes = false;
        let mut reload_themes = false;
        let mut save_theme = false;
        let theme_markers = self.theme.markers.clone();
        let mut save_name = std::mem::take(&mut self.save_theme_name);
        let mut class_name = std::mem::take(&mut self.marker_class_name);
        floater(ctx, "Settings", &mut open).default_width(380.0).default_height(600.0).show(ctx, |ui| {
            let s = &mut self.settings;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.strong("Theme");
            ui.horizontal(|ui| {
                let current = theme_names.iter().find(|(n, _)| n == &s.theme).map(|(_, l)| l.clone()).unwrap_or_else(|| s.theme.clone());
                egui::ComboBox::from_id_salt("theme").selected_text(current).show_ui(ui, |ui| {
                    for (name, label) in &theme_names {
                        if ui.selectable_value(&mut s.theme, name.clone(), label).clicked() {
                            theme_label = label.clone();
                        }
                    }
                });
                if ui.small_button("Reload").on_hover_text("Read the theme files again").clicked() {
                    reload_themes = true;
                }
                if ui.small_button("Open folder").on_hover_text("Where your own themes live").clicked() {
                    open_themes = true;
                }
            });
            ui.horizontal(|ui| {
                let mut hc = s.high_contrast;
                if active_is_hc && !s.high_contrast {
                    hc = true;
                }
                if ui.checkbox(&mut hc, "High contrast").on_hover_text("Thicker strokes and stronger colours; a custom high-contrast theme boosts itself").changed() {
                    if hc {
                        if !active_is_hc {
                            s.theme_before_hc = Some(s.theme.clone());
                            s.theme = format!("high-contrast-{}", appearance.code());
                        }
                        s.high_contrast = true;
                    } else {
                        s.high_contrast = false;
                        if let Some(prev) = s.theme_before_hc.take() {
                            s.theme = prev;
                        }
                    }
                }
                ui.weak(theme_label.clone());
            });
            ui.horizontal(|ui| {
                ui.label("Accent");
                let theme_accent = crate::theme::ThemeColors::default().accent;
                let shown = if s.accent_override { s.accent } else { [theme_accent[0], theme_accent[1], theme_accent[2]] };
                for (rgb, name) in settings::ACCENTS {
                    let c = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                    ui.painter().rect_filled(rect, 4.0, c);
                    if shown == rgb {
                        ui.painter().rect_stroke(rect.expand(2.0), 5.0, egui::Stroke::new(2.0, ui.visuals().text_color()), egui::StrokeKind::Outside);
                    }
                    if resp.on_hover_text(name).clicked() {
                        s.accent = rgb;
                        s.accent_override = true;
                    }
                }
                let mut custom = s.accent;
                if ui.color_edit_button_srgb(&mut custom).changed() {
                    s.accent = custom;
                    s.accent_override = true;
                }
                if s.accent_override && ui.small_button("Use theme").on_hover_text("Follow the theme's accent").clicked() {
                    s.accent_override = false;
                }
            });
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut save_name).hint_text("new theme name").desired_width(150.0));
                if ui.add_enabled(!save_name.trim().is_empty(), egui::Button::new("Save look as theme…")).on_hover_text("Writes the current colours and icons to a theme file").clicked() {
                    save_theme = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label("Interface scale");
                ui.add(egui::Slider::new(&mut s.ui_scale, settings::SCALE_RANGE.0..=settings::SCALE_RANGE.1).step_by(0.05));
            });
            ui.separator();
            ui.strong("Workspace & layout");
            ui.horizontal(|ui| {
                ui.label("Tab strip");
                for (v, n) in [(settings::TabStrip::Top, "Top"), (settings::TabStrip::Bottom, "Bottom")] {
                    ui.selectable_value(&mut s.layout.tab_strip, v, n);
                }
            });
            ui.horizontal(|ui| {
                ui.label("Details panel");
                for (v, n) in [(settings::Side::Right, "Right"), (settings::Side::Left, "Left")] {
                    ui.selectable_value(&mut s.layout.details_side, v, n);
                }
                ui.checkbox(&mut s.layout.details_open, "open");
            });
            ui.horizontal(|ui| {
                ui.label("Map zones");
                ui.checkbox(&mut s.layout.map_zones_open, "open");
            });
            ui.separator();
            ui.strong("Markers");
            ui.horizontal(|ui| {
                ui.label("Entity marker radius");
                let mut radius = s.marker_overrides.entity_radius.unwrap_or(theme_markers.entity_radius);
                if ui.add(egui::Slider::new(&mut radius, 2.0..=80.0).suffix(" u")).changed() {
                    s.marker_overrides.entity_radius = Some(radius);
                }
                if s.marker_overrides.entity_radius.is_some() && ui.small_button("Use theme").clicked() {
                    s.marker_overrides.entity_radius = None;
                }
            });
            for (name, label) in [("brush_world", "World brushes"), ("brush_mover", "Brush models"), ("static_model", "Static models"), ("terrain_base", "Terrain")] {
                marker_color_row(ui, &mut s.marker_overrides, &theme_markers, name, label);
            }
            for (name, label) in [("entity_spawn", "Spawns"), ("entity_path", "Path nodes"), ("entity_script", "Script"), ("entity_light", "Lights"), ("entity_other", "Other entities")] {
                marker_color_row(ui, &mut s.marker_overrides, &theme_markers, name, label);
            }
            for (name, label) in [("selection", "Selection"), ("hover", "Hover"), ("gizmo_x", "Gizmo X"), ("gizmo_y", "Gizmo Y"), ("gizmo_z", "Gizmo Z"), ("light_outline", "Light outline"), ("light_highlight", "Light highlight")] {
                marker_color_row(ui, &mut s.marker_overrides, &theme_markers, name, label);
            }
            ui.horizontal(|ui| {
                if ui.button("Use theme colors").clicked() {
                    s.marker_overrides.clear();
                }
                ui.weak("the theme is the shared look; these are yours");
            });
            let mut remove_class: Option<String> = None;
            for (class, color) in s.marker_overrides.entity_class.clone() {
                ui.horizontal(|ui| {
                    ui.label(&class);
                    let mut rgb = [color[0], color[1], color[2]];
                    if ui.color_edit_button_srgb(&mut rgb).changed() {
                        s.marker_overrides.entity_class.insert(class.clone(), [rgb[0], rgb[1], rgb[2], color[3]]);
                    }
                    if ui.small_button("×").clicked() {
                        remove_class = Some(class.clone());
                    }
                });
            }
            if let Some(class) = remove_class {
                s.marker_overrides.entity_class.remove(&class);
            }
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut class_name).hint_text("classname").desired_width(140.0));
                if ui.add_enabled(!class_name.trim().is_empty(), egui::Button::new("Color this class")).on_hover_text("An exact classname overrides the group colour").clicked() {
                    s.marker_overrides.entity_class.insert(class_name.trim().to_string(), theme_markers.entity_other);
                    class_name.clear();
                }
            });
            ui.separator();
            ui.strong("Image grid");
            ui.horizontal(|ui| {
                ui.label("Thumbnail size");
                ui.add(egui::Slider::new(&mut s.thumb, settings::THUMB_RANGE.0..=settings::THUMB_RANGE.1).step_by(16.0));
            });
            ui.horizontal(|ui| {
                ui.label("Thumbnail background");
                for (bg, name) in GridBackground::ALL {
                    ui.selectable_value(&mut s.grid_bg, bg, name);
                }
            });
            ui.separator();
            ui.strong("3D viewers");
            ui.horizontal(|ui| {
                ui.label("Renderer");
                for (b, name) in crate::render_scene::RenderBackend::ALL {
                    ui.selectable_value(&mut s.renderer, b, name);
                }
            }).response.on_hover_text(s.renderer.tooltip());
            ui.horizontal(|ui| {
                ui.label("Camera controls");
                for (c, name) in crate::viewer::CameraStyle::ALL {
                    ui.selectable_value(&mut s.camera_style, c, name);
                }
            }).response.on_hover_text(s.camera_style.hint());
            ui.separator();
            ui.strong("Image export");
            ui.horizontal(|ui| {
                ui.label("Format");
                for (f, name) in crate::imgexport::ImageFormat::ALL {
                    ui.selectable_value(&mut s.image_format, f, name);
                }
            });
            ui.horizontal(|ui| {
                ui.label("Normal maps");
                for (f, name) in crate::imgexport::NormalFix::ALL {
                    ui.selectable_value(&mut s.normal_fix, f, name);
                }
            }).response.on_hover_text("Rebuilds the blue channel from red and green. OpenGL for Blender and Maya, DirectX for Unreal and 3ds Max (green flipped)");
            ui.separator();
            ui.strong("Sound player");
            ui.horizontal_wrapped(|ui| {
                ui.label("View");
                for (v, name) in settings::SoundVisual::ALL {
                    ui.selectable_value(&mut s.sound_fx.visual, v, name);
                }
            });
            ui.horizontal(|ui| {
                ui.label("Color");
                for (m, name) in settings::SoundVisualMode::ALL {
                    ui.selectable_value(&mut s.sound_fx.mode, m, name);
                }
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut s.sound_fx.glow_scan, "Glow scan");
                ui.add_enabled(s.sound_fx.glow_scan, egui::Slider::new(&mut s.sound_fx.scan_fade_s, settings::SCAN_FADE_RANGE.0..=settings::SCAN_FADE_RANGE.1).step_by(0.05).suffix(" s").text("fade"));
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut s.sound_fx.pulse, "Pulse");
                ui.add_enabled(s.sound_fx.pulse, egui::Slider::new(&mut s.sound_fx.pulse_strength, 0.0..=1.0).step_by(0.05).text("strength"));
            });
            ui.horizontal(|ui| {
                ui.label("Reactive palette");
                for (p, name) in settings::ReactivePalette::ALL {
                    ui.selectable_value(&mut s.sound_fx.reactive_palette, p, name);
                }
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut s.sound_fx.analyser_trail, "Pro trail");
                ui.checkbox(&mut s.sound_fx.analyser_peak_hold, "Peak hold");
            });
            ui.horizontal(|ui| {
                ui.label("Pro fill");
                ui.add(egui::Slider::new(&mut s.sound_fx.analyser_fill, settings::ANALYSER_FILL_RANGE.0..=settings::ANALYSER_FILL_RANGE.1).step_by(0.02));
            });
            ui.horizontal(|ui| {
                ui.label("Pro tilt");
                ui.add(egui::Slider::new(&mut s.sound_fx.analyser_tilt, settings::ANALYSER_TILT_RANGE.0..=settings::ANALYSER_TILT_RANGE.1).step_by(0.5).suffix(" dB/oct"));
            });
            ui.separator();
            ui.strong("Data");
            ui.horizontal(|ui| {
                ui.label(format!("{} favourites, {} saved searches, {} recent folders", s.favourites.len(), s.searches.len(), s.recent.len()));
            });
            ui.horizontal(|ui| {
                if ui.button("Clear favourites").clicked() {
                    s.favourites.clear();
                }
                if ui.button("Clear recent folders").clicked() {
                    s.recent.clear();
                }
                if ui.button("Reset look").clicked() {
                    let d = Settings::default();
                    (s.theme, s.high_contrast, s.theme_before_hc, s.accent, s.accent_override, s.ui_scale, s.thumb, s.grid_bg, s.sound_fx) =
                        (d.theme, d.high_contrast, d.theme_before_hc, d.accent, d.accent_override, d.ui_scale, d.thumb, d.grid_bg, d.sound_fx);
                }
            });
            if let Some(p) = settings::config_path() {
                ui.weak(format!("Stored in {}", p.display()));
            }
            });
        });
        self.settings_open = open;
        self.save_theme_name = save_name.clone();
        self.marker_class_name = class_name;
        if save_theme {
            if let Some(dir) = crate::theme::themes_dir() {
                let _ = std::fs::create_dir_all(&dir);
                let mut theme = self.theme.clone();
                theme.name = save_name.trim().to_string();
                let path = dir.join(format!("{}.json", file_safe(&theme.name)));
                match serde_json::to_string_pretty(&theme.to_json()).map_err(anyhow::Error::from).and_then(|text| std::fs::write(&path, text).map_err(anyhow::Error::from)) {
                    Ok(()) => {
                        self.settings.theme = theme.name.clone();
                        self.save_settings();
                        self.refresh_theme();
                        self.toast(super::ToastKind::Ok, format!("theme saved to {}", path.display()));
                    }
                    Err(e) => self.toast(super::ToastKind::Error, format!("could not save the theme: {e:#}")),
                }
            }
        }
        if open_themes {
            if let Some(dir) = crate::theme::themes_dir() {
                let _ = std::fs::create_dir_all(&dir);
                super::workflow::reveal(&dir);
            }
        }
        if reload_themes {
            self.refresh_theme();
        }
        if self.settings != before {
            if self.settings.thumb != before.thumb {
                self.apply_thumb_size();
            }
            if self.settings.favourites != before.favourites {
                self.after_favourites_changed();
            }
            self.refresh_theme();
            self.save_settings();
        }
    }

    /// A new thumbnail size: thumbnails are made again at that size.
    pub(super) fn apply_thumb_size(&mut self) {
        THUMB_PX.store(self.settings.thumb, Ordering::Relaxed);
        self.thumbs.clear();
        self.status = "Regenerating thumbnails…".to_string();
    }

    pub(super) fn help_window(&mut self, ctx: &egui::Context) {
        if !self.help_open {
            return;
        }
        let mut open = true;
        floater(ctx, "Keyboard shortcuts", &mut open).default_width(360.0).show(ctx, |ui| {
            egui::Grid::new("keys").num_columns(2).spacing([24.0, 4.0]).show(ui, |ui| {
                for (k, what) in SHORTCUTS {
                    ui.strong(k);
                    ui.label(what);
                    ui.end_row();
                }
            });
            ui.separator();
            ui.weak("Click selects; Ctrl+click adds or removes; Shift+click selects a range.");
        });
        self.help_open = open;
    }

    // ---- shortcuts ------------------------------------------------------------------------------------------

    pub(super) fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let typing = ctx.memory(|m| m.focused()).is_some() && ctx.egui_wants_keyboard_input();
        let pressed = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        if pressed(Modifiers::COMMAND, Key::F) {
            // every tab's search box takes the focus; nothing else jumps to Images
            self.focus_search = true;
        }
        if pressed(Modifiers::COMMAND, Key::O) {
            if let Some(dir) = rfd::FileDialog::new().set_title("Game folder").pick_folder() {
                self.open_root(dir);
            }
        }
        if pressed(Modifiers::COMMAND, Key::Comma) {
            self.settings_open = !self.settings_open;
        }
        if pressed(Modifiers::NONE, Key::F1) {
            self.help_open = !self.help_open;
        }
        if typing {
            return;
        }
        if self.tab != crate::settings::TabId::Images {
            return;
        }
        if pressed(Modifiers::COMMAND, Key::A) {
            self.multi = self.visible.iter().copied().collect();
        }
        if pressed(Modifiers::NONE, Key::Escape) {
            self.multi.clear();
            self.batch_message = None;
        }
        if pressed(Modifiers::NONE, Key::F) {
            self.toggle_favourites();
        }
        if pressed(Modifiers::NONE, Key::E) && !self.batch_set().is_empty() {
            let kind = BatchKind::Image(self.settings.image_format, self.settings.normal_fix);
            self.start_batch(kind);
        }
        if pressed(Modifiers::COMMAND, Key::C) {
            if let Some(cat) = self.catalog.clone() {
                let names: Vec<String> = self.batch_set().iter().map(|&i| cat.entries[i].name.clone()).collect();
                if !names.is_empty() {
                    ctx.copy_text(names.join("\n"));
                }
            }
        }
        let mut step: Option<(isize, bool)> = None;
        for (key, d) in [(Key::ArrowLeft, -1isize), (Key::ArrowRight, 1), (Key::ArrowUp, -(self.last_cols as isize)), (Key::ArrowDown, self.last_cols as isize)] {
            if pressed(Modifiers::NONE, key) {
                step = Some((d, false));
            }
            if pressed(Modifiers::SHIFT, key) {
                step = Some((d, true));
            }
        }
        if let Some((d, extend)) = step {
            self.move_selection(d, extend);
        }
    }

    /// Moves the selection through the visible list; with `extend` the range from the anchor becomes the selection.
    fn move_selection(&mut self, delta: isize, extend: bool) {
        if self.visible.is_empty() {
            return;
        }
        let pos = self.selected.and_then(|s| self.visible.iter().position(|&v| v == s));
        let target = match pos {
            Some(p) => (p as isize + delta).clamp(0, self.visible.len() as isize - 1) as usize,
            None => 0,
        };
        let entry = self.visible[target];
        if extend {
            let anchor = self.anchor.and_then(|a| self.visible.iter().position(|&v| v == a)).unwrap_or(pos.unwrap_or(target));
            let (lo, hi) = (anchor.min(target), anchor.max(target));
            self.multi = self.visible[lo..=hi].iter().copied().collect();
        } else {
            self.multi.clear();
            self.anchor = Some(entry);
        }
        self.select(entry);
        self.scroll_to = Some(target / self.last_cols.max(1));
    }

    /// A click on a thumbnail: plain selects, Ctrl toggles, Shift selects a range from the anchor.
    pub(super) fn click_entry(&mut self, ei: usize, m: Modifiers) {
        if m.command {
            if self.multi.is_empty() {
                if let Some(s) = self.selected {
                    self.multi.insert(s);
                }
            }
            if !self.multi.remove(&ei) {
                self.multi.insert(ei);
            }
            self.anchor = Some(ei);
        } else if m.shift {
            let a = self.anchor.or(self.selected).unwrap_or(ei);
            let (pa, pb) = (self.visible.iter().position(|&v| v == a), self.visible.iter().position(|&v| v == ei));
            if let (Some(pa), Some(pb)) = (pa, pb) {
                self.multi = self.visible[pa.min(pb)..=pa.max(pb)].iter().copied().collect::<BTreeSet<_>>();
            }
        } else {
            self.multi.clear();
            self.anchor = Some(ei);
        }
        self.select(ei);
    }
}

const SHORTCUTS: [(&str, &str); 19] = [
    ("Ctrl+1..5", "switch SDK workspace (Library, World, Weapons, FX & Audio, Build & Zone)"),
    ("Ctrl+K", "command palette"),
    ("Ctrl+`", "toggle bottom drawer (Problems, Port Queue, Zone Diff, Log, Live Link)"),
    ("Ctrl+F", "search the list (images, materials, models, sounds)"),
    ("Ctrl+O", "open a game folder"),
    ("Ctrl+,", "settings"),
    ("F1", "this list"),
    ("Arrow keys", "move through the thumbnails"),
    ("Shift+arrows", "extend the selection"),
    ("Ctrl+A", "select everything shown"),
    ("Esc", "clear the selection"),
    ("F", "favourite or unfavourite the selection"),
    ("E", "export the selection (images: in the format of the settings)"),
    ("Ctrl+C", "copy the names of the selection"),
    ("Sounds tab", "Space plays or stops, Up and Down audition, E exports, Ctrl+C copies the name"),
    ("Search words", "!word excludes; width:>=2048  height  mips  size  length  rate  channels  bits compare a number"),
    ("Click", "select one image"),
    ("Ctrl+click", "add or remove an image"),
    ("Shift+click", "select a range"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_lose_only_the_characters_windows_forbids() {
        assert_eq!(file_safe("~spec-rg&x~1f#0"), "~spec-rg&x~1f#0");
        assert_eq!(file_safe("a/b\\c:d*e?f\"g<h>i|j"), "a_b_c_d_e_f_g_h_i_j");
    }

    #[test]
    fn a_batch_writes_every_file_and_counts_failures() {
        struct Fake;
        impl Provider for Fake {
            fn label(&self) -> &str {
                "fake"
            }
            fn list(&self) -> Result<Vec<source::Listing>> {
                Ok(vec![])
            }
            fn read(&self, key: &str) -> Result<Vec<u8>> {
                if key == "bad" { anyhow::bail!("unreadable") } else { Ok(vec![1, 2, 3]) }
            }
        }
        let dir = std::env::temp_dir().join(format!("codol-batch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p: Arc<dyn Provider> = Arc::new(Fake);
        let items = vec![
            BatchItem { name: "good one".into(), provider: Arc::clone(&p), key: "k".into() },
            BatchItem { name: "bad:one".into(), provider: Arc::clone(&p), key: "bad".into() },
        ];
        let summary = run_batch(BatchKind::Iwi, items, dir.clone());
        assert!(summary.contains("Wrote 1 file(s)") && summary.contains("1 failed") && summary.contains("bad:one"), "{summary}");
        assert_eq!(std::fs::read(dir.join("good one.iwi")).unwrap(), vec![1, 2, 3]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
