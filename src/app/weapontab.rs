//! The Weapons tab ("Weapon Porter"): scan weapons across CoDOL, IW3, IW4, IW5, and T6,
//! inspect their full dependency graph (models, slot-mapped anims, materials, sounds, FX, hideTags),
//! and export a complete weapon bundle in one click.

use super::App;
use crate::export::weapon::{self, GameKind, WeaponCatalog, WeaponExportOptions, WeaponExportReport, WeaponPreset};
use crate::imgexport::{ImageFormat, NormalFix, TexturePackMode};
use crate::zone::iw_assets::{SoundAliasDef, WeaponBundle};
use eframe::egui;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};

enum WeaponScanMsg {
    Batch {
        game: GameKind,
        weapons: Vec<WeaponBundle>,
        sound_aliases: Vec<SoundAliasDef>,
    },
    Done(Result<WeaponCatalog, String>),
}

pub(super) struct WeaponState {
    catalog: Option<Arc<WeaponCatalog>>,
    for_root: Option<PathBuf>,
    filter: String,
    applied: Option<(String, crate::settings::SortKey, crate::settings::SortDir, usize)>,
    visible: Vec<usize>,
    selected: Option<usize>,
    opts: WeaponExportOptions,
    with_hands_input: String,
    pub(super) message: Option<String>,
    scan_error: Option<String>,
    last_report: Option<(bool, String, Option<PathBuf>)>,
    progress: Arc<(AtomicUsize, AtomicUsize)>,
    rx: Option<Receiver<WeaponScanMsg>>,
    export_rx: Option<Receiver<Result<(WeaponExportReport, PathBuf), String>>>,
}

impl Default for WeaponState {
    fn default() -> Self {
        Self {
            catalog: None,
            for_root: None,
            filter: String::new(),
            applied: None,
            visible: Vec::new(),
            selected: None,
            opts: WeaponExportOptions::default(),
            with_hands_input: String::new(),
            message: None,
            scan_error: None,
            last_report: None,
            progress: Arc::new(Default::default()),
            rx: None,
            export_rx: None,
        }
    }
}

impl WeaponState {
    pub(super) fn is_busy(&self) -> bool {
        self.rx.is_some() || self.export_rx.is_some()
    }

    pub(super) fn reset(&mut self) {
        self.catalog = None;
        self.for_root = None;
        self.applied = None;
        self.visible.clear();
        self.selected = None;
        self.rx = None;
        self.export_rx = None;
        self.message = None;
        self.scan_error = None;
        self.last_report = None;
    }
}

impl App {
    fn start_weapon_scan(&mut self) {
        let Some(root) = self.root.clone() else { return };
        if self.weapons.rx.is_some() {
            return;
        }
        let progress = Arc::clone(&self.weapons.progress);
        progress.0.store(0, Ordering::Relaxed);
        progress.1.store(0, Ordering::Relaxed);
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        self.weapons.rx = Some(rx);
        self.weapons.for_root = Some(root.clone());
        self.weapons.message = None;
        self.weapons.scan_error = None;
        self.weapons.catalog = None;
        self.weapons.applied = None;
        self.weapons.selected = None;
        let job = self.jobs.start("Loading weapons");
        job.bind_atomics(Arc::clone(&progress));
        std::thread::spawn(move || {
            let _job = job;
            let tx_batch = tx.clone();
            let ctx_batch = ctx.clone();
            let res = weapon::collect_weapons_with(&root, Some(&progress), &|game, ws, als| {
                let _ = tx_batch.send(WeaponScanMsg::Batch {
                    game,
                    weapons: ws.to_vec(),
                    sound_aliases: als.to_vec(),
                });
                ctx_batch.request_repaint();
            })
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(WeaponScanMsg::Done(res));
            ctx.request_repaint();
        });
    }

    pub(super) fn poll_weapons(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.weapons.rx {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
            let mut msgs = Vec::new();
            while let Ok(m) = rx.try_recv() {
                msgs.push(m);
            }
            for msg in msgs {
                match msg {
                    WeaponScanMsg::Batch { game, weapons, sound_aliases } => {
                        let sel_name = self
                            .weapons
                            .catalog
                            .as_ref()
                            .and_then(|c| self.weapons.selected.and_then(|i| c.weapons.get(i)).map(|w| w.name.clone()));
                        let mut cat = self
                            .weapons
                            .catalog
                            .take()
                            .map(|arc| Arc::try_unwrap(arc).unwrap_or_else(|a| WeaponCatalog {
                                game: a.game,
                                weapons: a.weapons.clone(),
                                sound_aliases: a.sound_aliases.clone(),
                                localize: a.localize.clone(),
                                zones_read: a.zones_read,
                            }))
                            .unwrap_or_else(|| WeaponCatalog { game: Some(game), ..Default::default() });
                        cat.game = Some(game);
                        cat.weapons.extend(weapons);
                        cat.sound_aliases.extend(sound_aliases);
                        cat.weapons.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
                        if let Some(name) = sel_name {
                            self.weapons.selected = cat.weapons.iter().position(|w| w.name == name);
                        }
                        self.weapons.catalog = Some(Arc::new(cat));
                        self.weapons.applied = None;
                    }
                    WeaponScanMsg::Done(res) => {
                        self.weapons.rx = None;
                        match res {
                            Ok(cat) => {
                                let sel_name = self
                                    .weapons
                                    .catalog
                                    .as_ref()
                                    .and_then(|c| self.weapons.selected.and_then(|i| c.weapons.get(i)).map(|w| w.name.clone()));
                                self.weapons.message = Some(format!(
                                    "{}: {} weapons, {} sound aliases ({} zones)",
                                    cat.game.map_or("Game", |g| g.label()),
                                    cat.weapons.len(),
                                    cat.sound_aliases.len(),
                                    cat.zones_read
                                ));
                                self.weapons.selected = sel_name.and_then(|name| cat.weapons.iter().position(|w| w.name == name));
                                self.weapons.catalog = Some(Arc::new(cat));
                                self.weapons.applied = None;
                                self.weapons.scan_error = None;
                            }
                            Err(e) => {
                                self.weapons.scan_error = Some(e.clone());
                                self.weapons.message = Some(e);
                            }
                        }
                    }
                }
            }
        }
        if let Some(rx) = &self.weapons.export_rx {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
            if let Ok(res) = rx.try_recv() {
                self.weapons.export_rx = None;
                match res {
                    Ok((r, dir)) => {
                        let msg = format!(
                            "Exported {}: {} models, {} anims, {} sounds ({} missing), {} files -> {}",
                            r.weapon,
                            r.models_exported,
                            r.anims_exported,
                            r.sounds_exported,
                            r.sounds_missing.len(),
                            r.files_written.len(),
                            dir.display()
                        );
                        self.weapons.message = Some(msg.clone());
                        self.weapons.last_report = Some((true, msg, Some(dir)));
                    }
                    Err(e) => {
                        self.weapons.message = Some(e.clone());
                        self.weapons.last_report = Some((false, e, None));
                    }
                }
            }
        }
    }

    fn refilter_weapons(&mut self) {
        let Some(cat) = &self.weapons.catalog else {
            self.weapons.visible.clear();
            return;
        };
        let prefs = self.settings.list_prefs(crate::settings::TabId::Weapons).clone();
        let key = (self.weapons.filter.clone(), prefs.sort, prefs.dir, cat.weapons.len());
        if self.weapons.applied.as_ref() == Some(&key) {
            return;
        }
        let words: Vec<String> = self.weapons.filter.split_whitespace().map(str::to_lowercase).collect();
        let mut visible: Vec<usize> = cat
            .weapons
            .iter()
            .enumerate()
            .filter(|(_, w)| {
                let n = w.name.to_lowercase();
                let d = cat.display_text(&w.display_name).to_lowercase();
                words.iter().all(|word| n.contains(word.as_str()) || d.contains(word.as_str()))
            })
            .map(|(i, _)| i)
            .collect();
        crate::app::assetlist::sort_indices(&mut visible, |i| crate::app::assetlist::SortVal::Name(cat.weapons[i].name.to_lowercase()), &prefs);
        self.weapons.visible = visible;
        self.weapons.applied = Some(key);
    }

    fn export_selected_weapon(&mut self) {
        let (Some(root), Some(cat), Some(sel)) = (self.root.clone(), self.weapons.catalog.clone(), self.weapons.selected) else { return };
        let Some(bundle) = cat.weapons.get(sel).cloned() else { return };
        let Some(base) = rfd::FileDialog::new().set_title("Export weapon (a folder named after the weapon is created inside)").pick_folder() else { return };
        let dir = weapon::weapon_dir(&base, &bundle);
        let mut opts = self.weapons.opts.clone();
        let hands = self.weapons.with_hands_input.trim().to_string();
        opts.with_hands = (!hands.is_empty()).then_some(hands);
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        self.weapons.export_rx = Some(rx);
        self.weapons.last_report = Some((true, format!("Exporting {}…", bundle.name), None));
        let job = self.jobs.start(format!("Exporting weapon: {}", bundle.name));
        std::thread::spawn(move || {
            let _job = job;
            let res = weapon::export_weapon(&root, &bundle, &cat.sound_aliases, &dir, &opts)
                .map(|r| (r, dir))
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(res);
            ctx.request_repaint();
        });
    }

    pub(super) fn weapons_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.poll_weapons(&ctx);
        if self.root.is_none() {
            ui.centered_and_justified(|ui| {
                ui.label("Open a game folder first.");
            });
            return;
        }
        if self.weapons.catalog.is_none() && self.weapons.rx.is_none() && self.weapons.for_root != self.root {
            self.start_weapon_scan();
        }
        self.refilter_weapons();

        egui::Panel::left("weapon_list").resizable(true).default_size(340.0).show(ui, |ui| super::fixed_panel_ui(ui, |ui| {
            let row_size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(row_size, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(self.weapons.rx.is_none(), egui::Button::new("Rescan").small()).clicked() {
                    self.start_weapon_scan();
                }
            });
            {
                let mut prefs = self.settings.list_prefs(crate::settings::TabId::Weapons).clone();
                prefs.query = std::mem::take(&mut self.weapons.filter);
                crate::app::assetlist::controls(ui, crate::settings::TabId::Weapons, &mut prefs, &[crate::settings::SortKey::Name], &mut self.focus_search, &self.theme.icons);
                self.weapons.filter = prefs.query.clone();
                if prefs != *self.settings.list_prefs(crate::settings::TabId::Weapons) {
                    self.settings.lists.insert(crate::settings::TabId::Weapons, prefs);
                    self.save_settings();
                }
            }
            if self.weapons.rx.is_some() {
                let d = self.weapons.progress.0.load(Ordering::Relaxed);
                let t = self.weapons.progress.1.load(Ordering::Relaxed);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(if t > 0 { format!("Scanning zones {d}/{t}…") } else { "Scanning zones…".into() });
                });
            }
            if let Some(cat) = &self.weapons.catalog {
                crate::app::assetlist::count_label(ui, self.weapons.visible.len(), cat.weapons.len(), "weapons");
            } else if self.weapons.rx.is_none() {
                if let Some(err) = &self.weapons.scan_error {
                    ui.colored_label(crate::app::extras::col(self.theme.colors.error), err);
                } else {
                    ui.weak("No weapons found.");
                }
            }
            let Some(cat) = self.weapons.catalog.clone() else { return };
            let mut clicked = None;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, crate::app::assetlist::row_height(ui), self.weapons.visible.len(), |ui, range| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                for row in range {
                    let idx = self.weapons.visible[row];
                    let w = &cat.weapons[idx];
                    let disp = cat.display_text(&w.display_name);
                    let label = if disp.is_empty() || disp == w.name {
                        format!("{}   [{}]", w.name, w.zone)
                    } else {
                        format!("{}  ({disp})   [{}]", w.name, w.zone)
                    };
                    if ui.selectable_label(self.weapons.selected == Some(idx), label).clicked() {
                        clicked = Some(idx);
                    }
                }
            });
            if let Some(idx) = clicked {
                self.weapons.selected = Some(idx);
            }
        }));

        egui::CentralPanel::default().show(ui, |ui| {
            // Export configuration panel
            ui.group(|ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Preset:");
                    let mut preset = self.weapons.opts.preset;
                    egui::ComboBox::from_id_salt("weapon_preset")
                        .selected_text(WeaponPreset::ALL.iter().find(|(p, _)| *p == preset).map_or("", |(_, l)| *l))
                        .show_ui(ui, |ui| {
                            for (p, label) in WeaponPreset::ALL {
                                if ui.selectable_value(&mut preset, p, label).clicked() {
                                    self.weapons.opts = p.to_options();
                                }
                            }
                        });
                    let o = &mut self.weapons.opts;
                    ui.checkbox(&mut o.export.formats.cast, "Cast");
                    ui.checkbox(&mut o.export.formats.separate_cast_anims, "Separate anims");
                    ui.checkbox(&mut o.export.formats.xmodel_export, "XMODEL_EXPORT");
                    ui.checkbox(&mut o.export.formats.xanim_export, "XANIM_EXPORT");
                    ui.checkbox(&mut o.export.formats.semodel, "SEModel");
                    ui.checkbox(&mut o.export.formats.seanim, "SEAnim");
                    ui.checkbox(&mut o.export.formats.glb, "glTF");
                });
                ui.horizontal_wrapped(|ui| {
                    let o = &mut self.weapons.opts;
                    ui.label("Images:");
                    egui::ComboBox::from_id_salt("weap_img_fmt")
                        .selected_text(o.export.image_format.label())
                        .show_ui(ui, |ui| {
                            for (fmt, label) in ImageFormat::ALL {
                                ui.selectable_value(&mut o.export.image_format, fmt, label);
                            }
                        });
                    ui.label("Normals:");
                    egui::ComboBox::from_id_salt("weap_norm_fix")
                        .selected_text(NormalFix::ALL.iter().find(|(n, _)| *n == o.export.normal_fix).map_or("", |(_, l)| *l))
                        .show_ui(ui, |ui| {
                            for (nf, label) in NormalFix::ALL {
                                ui.selectable_value(&mut o.export.normal_fix, nf, label);
                            }
                        });
                    ui.label("Pack:");
                    egui::ComboBox::from_id_salt("weap_tex_pack")
                        .selected_text(TexturePackMode::ALL.iter().find(|(p, _)| *p == o.export.texture_pack).map_or("", |(_, l)| *l))
                        .show_ui(ui, |ui| {
                            for (pm, label) in TexturePackMode::ALL {
                                ui.selectable_value(&mut o.export.texture_pack, pm, label);
                            }
                        });
                    ui.checkbox(&mut o.all_lods, "All LODs");
                    ui.checkbox(&mut o.export.bake, "Bake anims");
                    ui.checkbox(&mut o.gdt, "GDT");
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label("Viewhands override:");
                    ui.add(egui::TextEdit::singleline(&mut self.weapons.with_hands_input).hint_text("optional model name").desired_width(180.0));
                    let busy = self.weapons.export_rx.is_some();
                    let ready = self.weapons.selected.is_some() && !busy;
                    if ui.add_enabled(ready, egui::Button::new("Export weapon bundle…")).clicked() {
                        self.export_selected_weapon();
                    }
                    if let Some((ok, msg, dir)) = &self.weapons.last_report {
                        ui.colored_label(crate::app::extras::col(if *ok { self.theme.colors.success } else { self.theme.colors.error }), msg);
                        if let Some(d) = dir {
                            if ui.button("Show in folder").clicked() {
                                super::workflow::reveal(d);
                            }
                        }
                    }
                });
            });

            ui.separator();
            let Some((cat, sel)) = self.weapons.catalog.as_ref().zip(self.weapons.selected) else {
                ui.weak("Select a weapon on the left to inspect its dependency graph.");
                return;
            };
            let Some(w) = cat.weapons.get(sel) else { return };
            let disp = cat.display_text(&w.display_name);
            ui.heading(if disp.is_empty() || disp == w.name { w.name.clone() } else { format!("{} — {disp}", w.name) });
            ui.weak(format!(
                "Zone: {} · Viewmodels: {} · Worldmodels: {} · Anims: {} · Sound aliases: {} · Effects: {}",
                w.zone,
                w.viewmodels.len(),
                w.worldmodels.len(),
                w.anims.len(),
                w.sound_aliases.len(),
                w.effects.len()
            ));

            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                egui::CollapsingHeader::new(format!("Models ({})", w.viewmodels.len() + w.worldmodels.len() + w.extra_models.len() + usize::from(w.hand_model.is_some())))
                    .default_open(true)
                    .show(ui, |ui| {
                        for m in &w.viewmodels {
                            ui.monospace(format!("viewmodel:   {m}"));
                        }
                        for m in &w.worldmodels {
                            ui.monospace(format!("worldmodel:  {m}"));
                        }
                        if let Some(h) = &w.hand_model {
                            ui.monospace(format!("viewhands:   {h}"));
                        }
                        for (role, m) in &w.extra_models {
                            ui.monospace(format!("{role:<12} {m}"));
                        }
                    });
                egui::CollapsingHeader::new(format!("Animations ({})", w.anims.len()))
                    .default_open(true)
                    .show(ui, |ui| {
                        for a in &w.anims {
                            ui.monospace(format!("{:<26} -> {}", a.slot, a.anim_name));
                        }
                    });
                egui::CollapsingHeader::new(format!("Sound Aliases ({}) & Notetrack Sounds ({})", w.sound_aliases.len(), w.notetrack_sounds.len()))
                    .default_open(false)
                    .show(ui, |ui| {
                        for (k, v) in &w.notetrack_sounds {
                            ui.monospace(format!("notetrack {k:<18} -> {v}"));
                        }
                        for (role, a) in &w.sound_aliases {
                            ui.monospace(format!("{role:<24} -> {a}"));
                        }
                    });
                egui::CollapsingHeader::new(format!("Effects ({}) · Materials ({}) · HideTags ({})", w.effects.len(), w.materials.len(), w.hide_tags.len()))
                    .default_open(false)
                    .show(ui, |ui| {
                        for (role, fx) in &w.effects {
                            ui.monospace(format!("fx {role:<22} -> {fx}"));
                        }
                        for (role, mat) in &w.materials {
                            ui.monospace(format!("mat {role:<21} -> {mat}"));
                        }
                        if !w.hide_tags.is_empty() {
                            ui.monospace(format!("hideTags: {}", w.hide_tags.join(", ")));
                        }
                    });
            });
        });
    }
}
