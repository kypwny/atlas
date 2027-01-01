//! The Effects tab: the effects of a zone (CoD4, WaW, MW2, BO1, MW3, BO2, CoD Online, Ghosts and Infinite Warfare),
//! listed and played in the 3D viewer.
//!
//! Picking a zone reads its effects together with those of `common_mp` (most effects draw materials that zone loads, and many
//! start effects defined there). The player is `fx::sim`; what it does not do is listed there.

use super::App;
use crate::fx::sim::{Frame, Player};
use crate::fx::def::LoadedModel;
use crate::fx::{ElemType, Library, Visual};
use crate::log;
use crate::modelindex::SurfaceTextures;
use crate::modeltex::{self, TexImage};
use crate::viewer::{self, Camera, Cull, Shading, Viewer};
use crate::zone::{export as zexport, fastfile};
use eframe::egui::{self, Color32, Pos2, Rect};
use glam::Vec3;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

type LoadResult = Result<(Library, String), String>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Facing {
    /// The effect's forward axis points up (how an effect plays on a floor).
    Up,
    /// Forward along +X (how `playfx` without a direction plays it).
    Forward,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum BottomTab {
    #[default]
    Timeline,
    Dependencies,
}

pub(super) struct EffectState {
    zones: Vec<(String, PathBuf)>,
    for_root: Option<PathBuf>,
    zone: Option<usize>,
    lib: Option<Arc<Library>>,
    names: Vec<String>,
    filter: String,
    /// The filtered and sorted effect indices (memoised by `applied`).
    visible: Vec<usize>,
    applied: Option<(String, crate::settings::SortKey, crate::settings::SortDir, usize)>,
    selected: Option<String>,
    /// The effect the camera was last framed for.
    framed: Option<String>,
    zones_rx: Option<Receiver<(PathBuf, Vec<(String, PathBuf)>)>>,
    rx: Option<Receiver<LoadResult>>,
    pub(super) message: Option<String>,
    viewer: Option<Viewer>,
    /// The theme's render colours (set by the app when the theme changes).
    chrome: viewer::RenderChrome,
    camera: Camera,
    ground_uploaded: bool,
    player: Option<Player>,
    playing: bool,
    repeat: bool,
    ground: bool,
    children: bool,
    speed: f32,
    facing: Facing,
    last: Option<Instant>,
    /// Restart the loop this many msec after the effect ends.
    idle: f64,
    tex_state: HashMap<String, bool>,
    /// The effect whose images and models `wanted_*` list.
    assets_for: Option<String>,
    wanted_images: Vec<String>,
    wanted_models: Vec<String>,
    /// Models effect elements place: `None` while loading or when not found.
    models: HashMap<String, Option<Arc<LoadedModel>>>,
    bottom_tab: BottomTab,
    model_tx: Sender<(String, Option<Arc<LoadedModel>>)>,
    model_rx: Receiver<(String, Option<Arc<LoadedModel>>)>,
    tex_tx: Option<Sender<(String, Result<TexImage, String>)>>,
    tex_rx: Option<Receiver<(String, Result<TexImage, String>)>>,
}

impl Default for EffectState {
    fn default() -> Self {
        let (tex_tx, tex_rx) = channel();
        let (model_tx, model_rx) = channel();
        EffectState {
            zones: Vec::new(),
            for_root: None,
            zone: None,
            lib: None,
            names: Vec::new(),
            filter: String::new(),
            visible: Vec::new(),
            applied: None,
            selected: None,
            framed: None,
            zones_rx: None,
            rx: None,
            message: None,
            viewer: None,
            chrome: Default::default(),
            camera: Camera { dist: 260.0, radius: 120.0, target: Vec3::new(0.0, 0.0, 40.0), ..Default::default() },
            ground_uploaded: false,
            player: None,
            playing: true,
            repeat: true,
            ground: true,
            children: true,
            speed: 1.0,
            facing: Facing::Up,
            last: None,
            idle: 0.0,
            tex_state: HashMap::new(),
            assets_for: None,
            wanted_images: Vec::new(),
            wanted_models: Vec::new(),
            models: HashMap::new(),
            bottom_tab: BottomTab::Timeline,
            model_tx,
            model_rx,
            tex_tx: Some(tex_tx),
            tex_rx: Some(tex_rx),
        }
    }
}

impl EffectState {
    pub(super) fn set_chrome(&mut self, chrome: &viewer::RenderChrome) {
        self.chrome = chrome.clone();
        if let Some(v) = &mut self.viewer {
            v.set_chrome(chrome);
        }
    }

    /// True the first time `name` is played (the camera frames it then, not on every restart).
    fn selected_changed(&mut self, name: &str) -> bool {
        if self.framed.as_deref() == Some(name) {
            return false;
        }
        self.framed = Some(name.to_string());
        true
    }

    /// An effect is playing: the window needs a new frame continuously.
    pub(super) fn animating(&self) -> bool {
        self.playing && self.player.is_some()
    }

    pub(super) fn is_busy(&self) -> bool {
        self.zones_rx.is_some() || self.rx.is_some() || self.tex_state.values().any(|done| !done)
    }
}

impl App {
    fn load_effect_zones(&mut self) {
        let Some(root) = self.root.clone() else { return };
        if self.effects.for_root.as_ref() == Some(&root) {
            return;
        }
        let chrome = self.effects.chrome.clone();
        self.effects = EffectState {
            for_root: Some(root.clone()),
            chrome,
            message: Some("Surveying effect zones…".to_string()),
            ..Default::default()
        };
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        let job = self.jobs.start("Surveying effect zones");
        self.effects.zones_rx = Some(rx);
        std::thread::spawn(move || {
            let _job = job;
            let loose = zexport::survey_files_loose(&root);
            let ifs_zones = crate::ifs::IfsStore::shared(&root)
                .map(|s| s.zone_entries())
                .unwrap_or_default();
            let total = loose.len() + ifs_zones.len();
            _job.set_progress(0, total);
            let mut seen = std::collections::HashSet::new();
            let mut zones: Vec<(String, PathBuf)> = Vec::new();
            for (i, p) in loose.into_iter().enumerate() {
                _job.set_progress(i + 1, total);
                if fastfile::peek(&p).is_ok_and(|k| crate::fx::def::can_read_zone(&k)) {
                    let name = p
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    if seen.insert(name.to_ascii_lowercase()) {
                        zones.push((name, p));
                    }
                }
            }
            let base = zones.len();
            for (k, (_, _, zone_key)) in ifs_zones.into_iter().enumerate() {
                _job.set_progress(base + k + 1, total);
                let fname = format!("{zone_key}.ff");
                if seen.insert(fname.to_ascii_lowercase()) {
                    let cached_path = crate::ifs::zone_cache_dir()
                        .map(|d| d.join(&fname))
                        .unwrap_or_else(|| root.join(&fname));
                    zones.push((fname, cached_path));
                }
            }
            zones.sort_by(|a, b| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()));
            let _ = tx.send((root, zones));
            ctx.request_repaint();
        });
    }

    fn start_effect_load(&mut self, zone: usize) {
        let (Some((name, mut path)), Some(root)) = (self.effects.zones.get(zone).cloned(), self.root.clone()) else { return };
        self.effects.zone = Some(zone);
        self.effects.message = Some(format!("Reading the effects of {name} …"));
        log::log(format!("effects: reading {name}"));
        let common: Option<(String, PathBuf)> = self
            .effects
            .zones
            .iter()
            .find(|z| z.0.eq_ignore_ascii_case("common_mp.ff"))
            .or_else(|| self.effects.zones.iter().find(|z| z.0.eq_ignore_ascii_case("common.ff")))
            .cloned()
            .filter(|(_, p)| *p != path);
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        let job = self.jobs.start(format!("Loading effects: {name}"));
        let stages = if common.is_some() { 2 } else { 1 };
        job.set_progress(0, stages);
        job.set_detail(&name);
        std::thread::spawn(move || {
            let _job = job;
            let r = (|| -> anyhow::Result<(Library, String)> {
                if !path.is_file()
                    && let Some(store) = crate::ifs::IfsStore::shared(&root)
                    && let Some(extracted) = store.ensure_zone_file(name.trim_end_matches(".ff"))
                {
                    path = extracted;
                }
                let key = zexport::find_key(&root).ok();
                let mut lib = Library::default();
                let n = lib.read_zone_any(&path, key.as_ref())?;
                _job.set_progress(1, stages);
                let mut note = format!("{n} effects in {name}");
                if let Some((cname, mut cpath)) = common {
                    _job.set_detail("common");
                    if !cpath.is_file()
                        && let Some(store) = crate::ifs::IfsStore::shared(&root)
                        && let Some(extracted) = store.ensure_zone_file(cname.trim_end_matches(".ff"))
                    {
                        cpath = extracted;
                    }
                    match lib.read_zone_any(&cpath, key.as_ref()) {
                        Ok(m) => note += &format!(", {m} more from common for the effects they start"),
                        Err(e) => log::log(format!("effects: common: {e:#}")),
                    }
                    _job.set_progress(2, stages);
                }
                Ok((lib, note))
            })();
            let _ = tx.send(r.map_err(|e| format!("{e:#}")));
            ctx.request_repaint();
        });
        self.effects.rx = Some(rx);
    }

    pub(super) fn poll_effects(&mut self) {
        if let Some(zrx) = &self.effects.zones_rx {
            match zrx.try_recv() {
                Ok((root, zones)) => {
                    self.effects.zones_rx = None;
                    if self.effects.for_root.as_ref() == Some(&root) {
                        self.effects.message = None;
                        self.effects.zones = zones;
                        if let Ok(want) = crate::config::env_var("FX_ZONE")
                            && let Some(i) = self.effects.zones.iter().position(|z| z.0.eq_ignore_ascii_case(&want))
                        {
                            self.start_effect_load(i);
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.effects.zones_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        let Some(rx) = &self.effects.rx else { return };
        let r = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.effects.rx = None;
                self.effects.message = Some("Effect loader worker ended unexpectedly.".into());
                return;
            }
        };
        self.effects.rx = None;
        match r {
            Ok((lib, note)) => {
                let zone_stem = self.effects.zone.and_then(|z| self.effects.zones.get(z)).map(|z| z.0.trim_end_matches(".ff").to_ascii_lowercase()).unwrap_or_default();
                // the list shows the zone's own effects; common_mp's are there to be started by them
                let mut names: Vec<String> = lib.effects.values().filter(|e| e.zone.eq_ignore_ascii_case(&zone_stem) && !e.elems.is_empty()).map(|e| e.name.clone()).collect();
                names.sort_by_key(|n| n.to_ascii_lowercase());
                log::log(format!("effects: {note}"));
                self.effects.message = Some(note);
                self.effects.names = names;
                let lib = Arc::new(lib);
                self.effects.lib = Some(lib.clone());
                self.effects.player = Some(Player::new(lib));
                let want = crate::config::env_var("FX_EFFECT").ok();
                let pick = want.and_then(|w| self.effects.names.iter().find(|n| n.eq_ignore_ascii_case(&w)).cloned()).or_else(|| self.effects.selected.clone().filter(|s| self.effects.names.contains(s)));
                self.effects.selected = None;
                if let Some(p) = pick {
                    self.play_effect(&p);
                }
            }
            Err(e) => {
                log::log(format!("effects: {e}"));
                self.effects.message = Some(e);
            }
        }
    }

    fn play_effect(&mut self, name: &str) {
        let fx = &mut self.effects;
        fx.selected = Some(name.to_string());
        fx.idle = 0.0;
        let forward = if fx.facing == Facing::Up { Vec3::Z } else { Vec3::X };
        if let Some(p) = &mut fx.player {
            p.reset();
            p.options.ground = fx.ground.then_some(0.0);
            p.options.children = fx.children;
            p.spawn_named(name, Frame::pointing(Vec3::ZERO, forward));
        }
        fx.playing = true;
        fx.last = None;
        if fx.selected_changed(name) {
            if let Some(e) = fx.lib.as_ref().and_then(|l| l.get(name)) {
                let r = e.reach();
                fx.camera.radius = r;
                fx.camera.dist = r * 1.8;
                fx.camera.target = Vec3::new(0.0, 0.0, r * 0.3);
            }
        }
    }

    /// Asks for the images and models the playing effect (and what it starts) needs and nobody asked for yet. Runs every frame, so
    /// what could not be asked for earlier (the image catalogue still being scanned, the model catalogue not there yet) is asked
    /// for as soon as it can be.
    fn request_effect_assets(&mut self) {
        let fx = &mut self.effects;
        let (Some(lib), Some(name)) = (fx.lib.clone(), fx.selected.clone()) else { return };
        if fx.assets_for.as_deref() != Some(name.as_str()) {
            fx.assets_for = Some(name.clone());
            fx.wanted_images = lib.images_for(&name);
            fx.wanted_models = lib.models_for(&name);
        }
        // models: from the zones the library read, else streamed files with their materials from the model index
        let new_models: Vec<String> = fx.wanted_models.iter().filter(|m| !fx.models.contains_key(*m)).cloned().collect();
        if !new_models.is_empty() {
            let (catalog, index) = (self.models.catalog(), self.models.index());
            let (tx, ctx) = (fx.model_tx.clone(), self.ctx.clone());
            for m in &new_models {
                fx.models.insert(m.clone(), None);
            }
            let total_models = new_models.len();
            let job = self.jobs.start(format!("Loading effect models ({total_models})"));
            job.set_progress(0, total_models);
            std::thread::spawn(move || {
                let _job = job;
                for (idx, m) in new_models.into_iter().enumerate() {
                    let l = crate::fx::view::find_model(&lib, catalog.as_deref(), index.as_deref(), &m);
                    if l.is_none() {
                        log::log(format!("effects: model {m} not found"));
                    }
                    let _ = tx.send((m, l));
                    _job.set_progress(idx + 1, total_models);
                    ctx.request_repaint();
                }
            });
        }
        let images = self.catalog.clone();
        let ifs_store = self.root.as_deref().and_then(crate::ifs::IfsStore::shared);
        if images.is_none() && ifs_store.is_none() {
            return;
        }
        let mut wanted: Vec<String> = fx.wanted_images.clone();
        for l in fx.models.values().flatten() {
            wanted.extend(l.textures.iter().flat_map(|t| [&t.color, &t.normal, &t.spec]).flatten().map(|n| n.to_ascii_lowercase()));
        }
        wanted.retain(|k| !fx.tex_state.contains_key(k));
        wanted.sort();
        wanted.dedup();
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
            fx.tex_state.insert(k.clone(), false);
        }
        let Some(tx) = fx.tex_tx.clone() else { return };
        let ctx = self.ctx.clone();
        let total_tex = wanted.len();
        let job = self.jobs.start(format!("Decoding effect textures ({total_tex})"));
        job.set_progress(0, total_tex);
        std::thread::spawn(move || {
            let _job = job;
            for (idx, key) in wanted.into_iter().enumerate() {
                let r = modeltex::load_image_or_ifs(images.as_deref(), ifs_store.as_deref(), &key)
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send((key, r));
                _job.set_progress(idx + 1, total_tex);
                ctx.request_repaint();
            }
        });
    }

    fn poll_effect_models(&mut self) {
        while let Ok((name, l)) = self.effects.model_rx.try_recv() {
            self.effects.models.insert(name, l);
        }
    }

    fn poll_effect_textures(&mut self) {
        let Some(rx) = &self.effects.tex_rx else { return };
        let mut got = Vec::new();
        while let Ok(x) = rx.try_recv() {
            got.push(x);
        }
        for (key, r) in got {
            match (&r, self.effects.viewer.as_mut()) {
                (Ok(img), Some(v)) => v.upload_texture(&key, img),
                (Err(e), _) => log::log(format!("effects: {e}")),
                _ => {}
            }
            self.effects.tex_state.insert(key, true);
        }
    }

    pub(super) fn effects_ui(&mut self, ui: &mut egui::Ui) {
        self.load_effect_zones();
        self.poll_effects();
        self.poll_effect_models();
        self.request_effect_assets();
        self.poll_effect_textures();
        if self.root.is_none() {
            egui::CentralPanel::default().show(ui, |ui| ui.label("Open a Call of Duty Online game folder to browse its effects."));
            return;
        }
        egui::Panel::left("fx_list").resizable(true).default_size(340.0).show(ui, |ui| super::fixed_panel_ui(ui, |ui| self.effect_list(ui)));
        egui::Panel::bottom("fx_elems").resizable(true).default_size(180.0).show(ui, |ui| super::fixed_panel_ui(ui, |ui| self.effect_elements(ui)));
        egui::CentralPanel::default().show(ui, |ui| self.effect_view(ui));
    }

    fn effect_list(&mut self, ui: &mut egui::Ui) {
        let mut load = None;
        let mut play = None;
        let prefs = {
            let mut prefs = self.settings.list_prefs(crate::settings::TabId::Effects).clone();
            prefs.query = std::mem::take(&mut self.effects.filter);
            crate::app::assetlist::controls(ui, crate::settings::TabId::Effects, &mut prefs, &[crate::settings::SortKey::Name], &mut self.focus_search, &self.theme.icons);
            self.effects.filter = prefs.query.clone();
            if prefs != *self.settings.list_prefs(crate::settings::TabId::Effects) {
                self.settings.lists.insert(crate::settings::TabId::Effects, prefs.clone());
                self.save_settings();
            }
            prefs
        };
        let fx = &mut self.effects;
        let current = fx.zone.and_then(|z| fx.zones.get(z)).map_or("pick a zone", |z| z.0.as_str()).to_string();
        ui.horizontal(|ui| {
            ui.label("Zone");
            egui::ComboBox::from_id_salt("fx_zone").width(240.0).selected_text(current).show_ui(ui, |ui| {
                for (i, (name, _)) in fx.zones.iter().enumerate() {
                    if ui.selectable_label(fx.zone == Some(i), name).clicked() {
                        load = Some(i);
                    }
                }
            });
            if fx.rx.is_some() {
                ui.spinner();
            }
        });
        ui.separator();
        let key = (fx.filter.to_ascii_lowercase(), prefs.sort, prefs.dir, fx.names.len());
        if fx.applied.as_ref() != Some(&key) {
            let filter = key.0.clone();
            let mut visible: Vec<usize> = (0..fx.names.len()).filter(|&i| filter.is_empty() || fx.names[i].to_ascii_lowercase().contains(&filter)).collect();
            crate::app::assetlist::sort_indices(&mut visible, |i| crate::app::assetlist::SortVal::Name(fx.names[i].to_ascii_lowercase()), &prefs);
            fx.visible = visible;
            fx.applied = Some(key);
        }
        crate::app::assetlist::count_label(ui, fx.visible.len(), fx.names.len(), "effects");
        let visible = fx.visible.clone();
        crate::app::assetlist::rows(ui, visible.len(), |ui, row| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            let name = &fx.names[visible[row]];
            let on = fx.selected.as_deref() == Some(name.as_str());
            if ui.selectable_label(on, name.as_str()).clicked() {
                play = Some(name.clone());
            }
        });
        if let Some(i) = load {
            self.start_effect_load(i);
        }
        if let Some(n) = play {
            self.play_effect(&n);
        }
    }

    fn effect_elements(&mut self, ui: &mut egui::Ui) {
        let mut scrub_ms: Option<f64> = None;
        let mut copy_missing: Option<String> = None;
        let colors = self.theme.colors.clone();
        let fx = &mut self.effects;
        let (Some(lib), Some(name)) = (&fx.lib, &fx.selected) else {
            ui.weak("Pick an effect to see its elements.");
            return;
        };
        let Some(e) = lib.get(name) else { return };
        let missing_fx: Vec<String> = fx
            .player
            .as_ref()
            .map(|p| p.missing.clone())
            .unwrap_or_default();
        let missing_imgs: Vec<String> = fx
            .wanted_images
            .iter()
            .filter(|k| fx.tex_state.get(k.as_str()).is_none_or(|&ok| !ok))
            .cloned()
            .collect();
        let missing_models: Vec<String> = fx
            .wanted_models
            .iter()
            .filter(|m| fx.models.get(m.as_str()).is_none_or(Option::is_none))
            .cloned()
            .collect();
        let total_missing = missing_fx.len() + missing_imgs.len() + missing_models.len();

        ui.horizontal_wrapped(|ui| {
            ui.strong(&e.name);
            ui.separator();
            ui.selectable_value(&mut fx.bottom_tab, BottomTab::Timeline, "Timeline");
            let dep_label = if total_missing > 0 {
                format!("Dependencies ({total_missing} missing)")
            } else {
                "Dependencies".to_string()
            };
            ui.selectable_value(&mut fx.bottom_tab, BottomTab::Dependencies, dep_label);
            ui.separator();
            ui.weak(format!("{} looping · {} one-shot · {} emission", e.looping, e.one_shot, e.emission));
            if total_missing > 0 && ui.small_button("Copy missing").clicked() {
                let mut lines = Vec::new();
                for m in &missing_fx {
                    lines.push(format!("fx,{m}"));
                }
                for m in &missing_models {
                    lines.push(format!("xmodel,{m}"));
                }
                for m in &missing_imgs {
                    lines.push(format!("image,{m}"));
                }
                copy_missing = Some(lines.join("\n"));
            }
        });

        match fx.bottom_tab {
            BottomTab::Timeline => {
                // Compute time span (ms) from element spawn delays + lifetimes.
                let mut max_ms = 500.0_f64;
                for (i, el) in e.elems.iter().enumerate() {
                    let start = if i < e.looping { 0.0 } else { el.spawn[0].max(0) as f64 };
                    let life = (el.life_msec[0].max(0) + el.life_msec[1].max(0)) as f64;
                    max_ms = max_ms.max(start + life.max(50.0));
                }
                let play_ms = fx.player.as_ref().map_or(0.0, |p| p.time.max(0.0));
                let play_t = (play_ms / max_ms).clamp(0.0, 1.0) as f32;

                egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                    let bar_w = (ui.available_width() - 420.0).clamp(160.0, 520.0);
                    egui::Grid::new("fx_elem_grid").striped(true).num_columns(7).show(ui, |ui| {
                        for h in ["#", "run", "type", "timeline", "life ms", "visual", "starts"] {
                            ui.strong(h);
                        }
                        ui.end_row();
                        for (i, el) in e.elems.iter().enumerate() {
                            let (run, bar_col) = if i < e.looping {
                                ("looping", crate::app::extras::col3(colors.accent))
                            } else if i < e.looping + e.one_shot {
                                ("one-shot", crate::app::extras::col3(colors.success))
                            } else {
                                ("emission", crate::app::extras::col3(colors.warning))
                            };
                            ui.monospace(i.to_string());
                            ui.label(run);
                            ui.label(el.elem_type.name());

                            // Interactive horizontal timing bar + playhead marker
                            let (rect, resp) = ui.allocate_exact_size(egui::vec2(bar_w, 16.0), egui::Sense::click_and_drag());
                            if (resp.clicked() || resp.dragged())
                                && let Some(pos) = resp.interact_pointer_pos()
                            {
                                let t = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64;
                                scrub_ms = Some(t * max_ms);
                            }
                            let painter = ui.painter();
                            painter.rect_filled(rect, 3.0, crate::app::extras::col(colors.extreme_bg));
                            let start_ms = if i < e.looping { 0.0 } else { el.spawn[0].max(0) as f64 };
                            let end_ms = if i < e.looping {
                                max_ms
                            } else {
                                (start_ms + (el.life_msec[0].max(1) + el.life_msec[1].max(0)) as f64).min(max_ms)
                            };
                            let x0 = rect.left() + (start_ms / max_ms).clamp(0.0, 1.0) as f32 * rect.width();
                            let x1 = rect.left() + (end_ms / max_ms).clamp(0.0, 1.0) as f32 * rect.width();
                            let span = Rect::from_min_max(Pos2::new(x0, rect.top() + 3.0), Pos2::new(x1.max(x0 + 3.0), rect.bottom() - 3.0));
                            painter.rect_filled(span, 2.0, bar_col);
                            // Playhead line
                            let px = rect.left() + play_t * rect.width();
                            painter.line_segment(
                                [Pos2::new(px, rect.top()), Pos2::new(px, rect.bottom())],
                                egui::Stroke::new(1.5, crate::app::extras::col(colors.text)),
                            );
                            resp.on_hover_text(format!("{start_ms:.0}–{end_ms:.0} ms (click/drag to scrub)"));

                            ui.monospace(format!("{} + {}", el.life_msec[0], el.life_msec[1]));
                            let visual = el.visuals.iter().map(|v| v.label()).collect::<Vec<_>>().join(", ");
                            let missing = el.visuals.iter().any(|v| matches!(v, Visual::Material { textures, .. } if textures.color.is_none()));
                            if missing && el.elem_type != ElemType::Model {
                                ui.colored_label(crate::app::extras::col(colors.warning), visual)
                                    .on_hover_text("This material's images were not found in the zone or common_mp: drawn as a soft spot");
                            } else {
                                ui.label(visual);
                            }
                            let starts: Vec<String> = [("impact", &el.on_impact), ("death", &el.on_death), ("emits", &el.emitted)]
                                .iter()
                                .filter_map(|(k, v)| v.as_ref().map(|v| format!("{k} {v}")))
                                .collect();
                            ui.label(starts.join(", "));
                            ui.end_row();
                        }
                    });
                });
            }
            BottomTab::Dependencies => {
                egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                    egui::Grid::new("fx_deps_grid").striped(true).num_columns(3).show(ui, |ui| {
                        for h in ["kind", "asset", "status"] {
                            ui.strong(h);
                        }
                        ui.end_row();
                        for img in &fx.wanted_images {
                            let ok = fx.tex_state.get(img.as_str()).copied().unwrap_or(false);
                            ui.label("image");
                            ui.monospace(img);
                            let (tag, col) = if ok {
                                ("[OK]", crate::app::extras::col(colors.success))
                            } else if fx.tex_state.contains_key(img.as_str()) {
                                ("[LOADING]", crate::app::extras::col(colors.warning))
                            } else {
                                ("[MISSING]", crate::app::extras::col(colors.error))
                            };
                            ui.colored_label(col, tag);
                            ui.end_row();
                        }
                        for mdl in &fx.wanted_models {
                            let entry = fx.models.get(mdl.as_str());
                            ui.label("xmodel");
                            ui.monospace(mdl);
                            let (tag, col) = match entry {
                                Some(Some(_)) => ("[OK]", crate::app::extras::col(colors.success)),
                                Some(None) => ("[MISSING]", crate::app::extras::col(colors.error)),
                                None => ("[PENDING]", crate::app::extras::col(colors.warning)),
                            };
                            ui.colored_label(col, tag);
                            ui.end_row();
                        }
                        for mfx in &missing_fx {
                            ui.label("fx");
                            ui.monospace(mfx);
                            ui.colored_label(crate::app::extras::col(colors.error), "[MISSING]");
                            ui.end_row();
                        }
                    });
                    if fx.wanted_images.is_empty() && fx.wanted_models.is_empty() && missing_fx.is_empty() {
                        ui.weak("No external dependencies recorded for this effect.");
                    }
                });
            }
        }

        if let Some(text) = copy_missing {
            ui.ctx().copy_text(text);
            self.toast(crate::app::ToastKind::Ok, "Copied missing FX dependencies to clipboard");
        }
        if let Some(target_ms) = scrub_ms {
            let fx = &mut self.effects;
            let name = fx.selected.clone();
            if let (Some(n), Some(p)) = (name, fx.player.as_mut()) {
                let forward = if fx.facing == Facing::Up { Vec3::Z } else { Vec3::X };
                p.reset();
                p.options.ground = fx.ground.then_some(0.0);
                p.options.children = fx.children;
                p.spawn_named(&n, Frame::pointing(Vec3::ZERO, forward));
                let mut left = target_ms.max(0.0);
                while left > 0.0 {
                    let step = left.min(16.0);
                    p.update(step);
                    left -= step;
                }
                fx.playing = false;
                fx.last = None;
            }
        }
    }

    fn effect_view(&mut self, ui: &mut egui::Ui) {
        if self.effects.viewer.is_none() {
            self.effects.viewer = self.wgpu_state.as_ref().map(Viewer::new);
            self.effects.ground_uploaded = false;
            // images uploaded to the old viewer are gone
            self.effects.tex_state.clear();
        }
        let mut replay = false;
        let mut renderer_changed = false;
        let fx = &mut self.effects;
        ui.horizontal_wrapped(|ui| {
            renderer_changed |= viewer::renderer_dropdown_ui(
                ui,
                "fx_renderer",
                &mut self.settings.renderer,
                fx.viewer.as_mut(),
            );
            if ui.button(if fx.playing { "Pause" } else { "Play" }).on_hover_text("Space").clicked() {
                fx.playing = !fx.playing;
                fx.last = None;
            }
            if ui.button("Restart").on_hover_text("Plays the effect again from the start (R)").clicked() {
                replay = true;
            }
            if ui.button("Reset cam").on_hover_text("Frame camera to effect bounds").clicked()
                && let Some(e) = fx.selected.as_deref().and_then(|n| fx.lib.as_ref().and_then(|l| l.get(n)))
            {
                let r = e.reach();
                fx.camera.radius = r;
                fx.camera.dist = r * 1.8;
                fx.camera.target = Vec3::new(0.0, 0.0, r * 0.3);
            }
            if let Some(p) = &mut fx.player {
                if ui.button("Stop looping").on_hover_text("Lets the looping elements end; what is alive plays out").clicked() {
                    p.stop_looping();
                }
            }
            ui.checkbox(&mut fx.repeat, "Repeat").on_hover_text("Starts the effect again a second after it has ended (decals it left behind do not count)");
            ui.add(egui::Slider::new(&mut fx.speed, 0.05..=4.0).logarithmic(true).text("speed"));
            ui.separator();
            if ui.checkbox(&mut fx.ground, "Ground").on_hover_text("Elements that collide stop on the floor (and start their impact effect)").changed() {
                replay = true;
            }
            if ui.checkbox(&mut fx.children, "Child effects").on_hover_text("Starts the effects elements emit, start on impact or death, and runners").changed() {
                replay = true;
            }
            egui::ComboBox::from_id_salt("fx_facing").selected_text(if fx.facing == Facing::Up { "forward: up" } else { "forward: +X" }).show_ui(ui, |ui| {
                replay |= ui.selectable_value(&mut fx.facing, Facing::Up, "forward: up").changed();
                replay |= ui.selectable_value(&mut fx.facing, Facing::Forward, "forward: +X").changed();
            });
            if let Some(p) = &fx.player {
                let state = if p.playing() { "" } else if fx.repeat { ", ended: repeats" } else { ", ended" };
                ui.weak(format!("{:.2} s, {} elements{state}", p.time / 1000.0, p.particle_count()));
            }
            if self.catalog.is_none() {
                ui.colored_label(crate::app::extras::col(self.theme.colors.warning), "images: waiting for the image catalogue (soft spots until then)");
            } else {
                let pending = fx.tex_state.values().filter(|d| !**d).count();
                if pending > 0 {
                    ui.weak(format!("loading {pending} images"));
                }
            }
            ui.weak(self.settings.camera_style.hint());
        });
        if renderer_changed {
            self.save_settings();
        }
        let fx = &mut self.effects;
        if !ui.ctx().egui_wants_keyboard_input() {
            if ui.input(|i| i.key_pressed(egui::Key::R)) {
                replay = true;
            }
            if ui.input(|i| i.key_pressed(egui::Key::Space)) {
                fx.playing = !fx.playing;
                fx.last = None;
            }
        }
        if replay {
            if let Some(n) = self.effects.selected.clone() {
                self.play_effect(&n);
            }
        }
        let fx = &mut self.effects;
        // the clock
        let now = Instant::now();
        let dt = fx.last.map_or(0.0, |l| now.duration_since(l).as_secs_f64() * 1000.0);
        fx.last = Some(now);
        let mut restart = false;
        if let (true, Some(p)) = (fx.playing, &mut fx.player) {
            p.update(dt * fx.speed as f64);
            // decals left behind do not hold the repeat back
            if !p.playing() && fx.selected.is_some() {
                fx.idle += dt;
                if fx.repeat && fx.idle > 1000.0 {
                    restart = true;
                }
            }
            ui.ctx().request_repaint();
        }
        let (resp, size) = viewer::viewport_rect(ui);
        let rect = resp.rect;
        viewer::camera_input(ui, &resp, rect.height(), &mut fx.camera, self.settings.camera_style, 1.0);
        let tex = match (&mut fx.viewer, &fx.player) {
            (Some(v), player) => {
                v.set_backend(self.settings.renderer);
                if !fx.ground_uploaded {
                    let g = crate::fx::view::ground_model();
                    // drawn without writing depth: sprites that dip below the floor show through it instead of being cut off
                    let floor = crate::modelindex::MaterialState { cull: 1, depth_write: false, technique: 0, ..Default::default() };
                    v.set_model(Some(&g), &[SurfaceTextures::default()], &[Some(floor)], &[]);
                    fx.ground_uploaded = true;
                }
                let (eye, right, up) = fx.camera.eye_axes();
                let list = player.as_ref().map(|p| p.draw(eye, right, up));
                let batches = list.as_ref().map_or(Vec::new(), |l| crate::fx::view::batches(l, right, up));
                v.set_fx(&batches);
                v.set_fx_models(&list.as_ref().map_or(Vec::new(), |l| crate::fx::view::models(l, &fx.models)));
                v.render(size, &fx.camera, Shading::Textured, Cull::None, false, &[true])
            }
            _ => None,
        };
        match tex {
            Some(id) => {
                ui.painter().image(id, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            }
            None => {
                ui.painter().rect_filled(rect, 0.0, crate::app::extras::rgb(self.theme.markers.viewport_bg));
                ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "The GPU renderer is not available", egui::FontId::proportional(16.0), crate::app::extras::col(self.theme.colors.muted));
            }
        }
        if restart {
            if let Some(n) = self.effects.selected.clone() {
                self.play_effect(&n);
            }
        }
    }
}
