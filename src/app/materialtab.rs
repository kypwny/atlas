//! The Materials tab: the game's materials from the model index with the images each one uses, exported as a JSON description
//! plus those images (in the format of the settings), so a material can be rebuilt in another program.

use super::App;
use crate::imgexport;
use crate::iwi::{self, Header};
use crate::log;
use crate::modelindex::{self, Material};
use crate::query::Query;
use crate::source::Catalog;
use anyhow::{Context, Result};
use eframe::egui;
use serde_json::json;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};

const PROPS: &[&str] = &["textures", "images"];

#[derive(Default)]
pub(super) struct MaterialState {
    filter: String,
    applied: Option<(String, crate::settings::SortKey, crate::settings::SortDir, usize)>,
    visible: Vec<usize>,
    selected: Option<String>,
    pub(super) message: Option<String>,
    /// Which index (or zone material list) the visible list was made from, so a rebuild refreshes it.
    index_key: usize,
    zone_materials: Vec<Material>,
    for_root: Option<PathBuf>,
    rx: Option<Receiver<Result<Vec<Material>, String>>>,
    progress: Arc<(AtomicUsize, AtomicUsize)>,
    generation: usize,
}

impl MaterialState {
    pub(super) fn reset(&mut self) {
        self.zone_materials.clear();
        self.for_root = None;
        self.rx = None;
        self.applied = None;
        self.visible.clear();
        self.selected = None;
        self.message = None;
        self.generation = self.generation.wrapping_add(1);
    }

    pub(super) fn is_busy(&self) -> bool {
        self.rx.is_some()
    }
}

fn semantic_name(s: u8) -> String {
    match s {
        modelindex::SEMANTIC_COLOR => "colour".into(),
        modelindex::SEMANTIC_DETAIL => "detail".into(),
        modelindex::SEMANTIC_NORMAL => "normal".into(),
        modelindex::SEMANTIC_SPECULAR => "specular".into(),
        other => format!("semantic {other}"),
    }
}

fn image_count(m: &Material) -> usize {
    m.textures.iter().filter(|t| t.image.is_some()).count()
}

fn prop(m: &Material, name: &str) -> Option<f64> {
    match name {
        "textures" => Some(m.textures.len() as f64),
        "images" => Some(image_count(m) as f64),
        _ => None,
    }
}

/// The JSON that describes a material.
pub(super) fn material_json(m: &Material) -> serde_json::Value {
    json!({
        "name": m.name,
        "techset": m.techset,
        "render": m.render.map(|r| r.describe()),
        "textures": m.textures.iter().map(|t| json!({
            "semantic": semantic_name(t.semantic),
            "semantic_id": t.semantic,
            "sampler": t.sampler,
            "image": t.image,
        })).collect::<Vec<_>>(),
        "constants": m.constants.iter().map(|(n, v)| json!({"name": n, "value": v})).collect::<Vec<_>>(),
    })
}

/// Writes one image of the catalogue under `dir` in the chosen format; `Ok(false)` when the catalogue does not have it.
fn write_image(cat: &Catalog, name: &str, dir: &Path, format: imgexport::ImageFormat, fix: imgexport::NormalFix) -> Result<bool> {
    let key = name.to_ascii_lowercase();
    let Ok(i) = cat.entries.binary_search_by(|e| e.name.as_str().cmp(key.as_str())) else { return Ok(false) };
    let entry = &cat.entries[i];
    let Some(v) = entry.variants.iter().filter(|v| v.header.is_some()).max_by_key(|v| v.header.as_ref().map_or(0, |h| h.width as u64 * h.height as u64)) else { return Ok(false) };
    let data = cat.providers[v.provider].read(&v.key)?;
    let h = Header::parse(&data)?;
    let level = iwi::decode_level(&data, &h, 0)?;
    let normal = imgexport::looks_like_normal_map(&entry.name, h.is_normal_map());
    imgexport::write_face(&dir.join(format!("{}.{}", super::extras::file_safe(&entry.name), format.extension())), &level, 0, format, normal, fix).context(name.to_string())?;
    Ok(true)
}

/// Writes materials as `materials/<name>.json` and their images as `images/<image>.<ext>` under `out`. Returns (materials, images
/// written, images the catalogue did not have).
pub(super) fn export_materials(mats: &[&Material], cat: Option<&Catalog>, out: &Path, format: imgexport::ImageFormat, fix: imgexport::NormalFix) -> Result<(usize, usize, usize)> {
    let mdir = out.join("materials");
    let idir = out.join("images");
    std::fs::create_dir_all(&mdir)?;
    let mut seen = BTreeSet::new();
    let (mut written, mut missing) = (0usize, 0usize);
    for m in mats {
        let json = serde_json::to_string_pretty(&material_json(m))?;
        std::fs::write(mdir.join(format!("{}.json", super::extras::file_safe(&m.name))), json)?;
        let Some(cat) = cat else { continue };
        for t in &m.textures {
            let Some(img) = &t.image else { continue };
            if !seen.insert(img.to_ascii_lowercase()) {
                continue;
            }
            std::fs::create_dir_all(&idir)?;
            match write_image(cat, img, &idir, format, fix) {
                Ok(true) => written += 1,
                Ok(false) => missing += 1,
                Err(_) => missing += 1,
            }
        }
    }
    Ok((mats.len(), written, missing))
}

impl App {
    fn start_zone_material_scan(&mut self) {
        let Some(root) = self.root.clone() else { return };
        if self.materials.rx.is_some() {
            return;
        }
        let progress = Arc::clone(&self.materials.progress);
        progress.0.store(0, Ordering::Relaxed);
        progress.1.store(0, Ordering::Relaxed);
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        self.materials.rx = Some(rx);
        self.materials.for_root = Some(root.clone());
        self.materials.message = None;
        let job = self.jobs.start("Loading materials");
        job.bind_atomics(Arc::clone(&progress));
        std::thread::spawn(move || {
            let _job = job;
            let r = crate::export::weapon::collect_materials(&root, Some(&progress)).map_err(|e| format!("{e:#}"));
            let _ = tx.send(r);
            ctx.request_repaint();
        });
    }

    pub(super) fn poll_zone_materials(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.materials.rx else { return };
        ctx.request_repaint_after(std::time::Duration::from_millis(150));
        let res = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.materials.rx = None;
                self.materials.message = Some("Material loader worker ended unexpectedly.".into());
                return;
            }
        };
        self.materials.rx = None;
        match res {
            Ok(list) => {
                log::log(format!("materials: loaded {} zone materials", list.len()));
                self.materials.message = Some(format!("Loaded {} zone materials", list.len()));
                self.materials.zone_materials = list;
                self.materials.generation = self.materials.generation.wrapping_add(1);
                self.materials.applied = None;
            }
            Err(e) => {
                log::log(format!("materials: {e}"));
                self.materials.message = Some(e);
            }
        }
    }

    pub(super) fn materials_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.poll_zone_materials(&ctx);
        let index = self.models.index();
        let is_zone_game = self
            .root
            .as_deref()
            .and_then(crate::export::weapon::detect_game_kind)
            .is_some_and(|k| k != crate::export::weapon::GameKind::CoDol);
        if index.is_none() && is_zone_game && self.materials.rx.is_none() && self.materials.for_root != self.root {
            self.start_zone_material_scan();
        }
        if index.is_none() && self.materials.zone_materials.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(40.0);
                if self.materials.rx.is_some() {
                    let done = self.materials.progress.0.load(Ordering::Relaxed);
                    let total = self.materials.progress.1.load(Ordering::Relaxed);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(if total > 0 {
                            format!("Scanning zone materials ({done}/{total})…")
                        } else {
                            "Scanning zone materials…".to_string()
                        });
                    });
                } else if is_zone_game {
                    ui.label("Materials live inside the game's .ff zones.");
                    if ui.button("Scan zone materials").clicked() {
                        self.start_zone_material_scan();
                    }
                } else {
                    ui.label("Materials come from the model index, which reads the game's zones.");
                    if ui.add_enabled(self.root.is_some() && !self.models.is_busy(), egui::Button::new("Build the model index")).clicked() {
                        self.models.build_index();
                    }
                    if self.root.is_none() {
                        crate::app::assetlist::empty_folder_state(ui, "Materials");
                    }
                }
            });
            return;
        }
        let zone_mats = self.materials.zone_materials.clone();
        let all: Vec<&Material> = match &index {
            Some(idx) => idx.materials(),
            None => zone_mats.iter().collect(),
        };
        let key = match &index {
            Some(idx) => Arc::as_ptr(idx) as usize,
            None => self.materials.generation.wrapping_mul(2) | 1,
        };
        if self.materials.index_key != key {
            self.materials.index_key = key;
            self.materials.applied = None;
        }
        let ftext = self.materials.filter.clone();
        let prefs = self.settings.list_prefs(crate::settings::TabId::Materials).clone();
        let key = (ftext.clone(), prefs.sort, prefs.dir, 0);
        if self.materials.applied.as_ref() != Some(&key) {
            let q = Query::parse(&ftext, PROPS);
            let mut visible: Vec<usize> = (0..all.len()).filter(|&i| q.matches(&all[i].name.to_lowercase(), |p| prop(all[i], p))).collect();
            crate::app::assetlist::sort_indices(&mut visible, |i| crate::app::assetlist::SortVal::Name(all[i].name.to_lowercase()), &prefs);
            self.materials.visible = visible;
            self.materials.applied = Some(key);
        }
        {
            let mut prefs = self.settings.list_prefs(crate::settings::TabId::Materials).clone();
            prefs.query = std::mem::take(&mut self.materials.filter);
            crate::app::assetlist::controls(ui, crate::settings::TabId::Materials, &mut prefs, &[crate::settings::SortKey::Name], &mut self.focus_search, &self.theme.icons);
            self.materials.filter = prefs.query.clone();
            if prefs != *self.settings.list_prefs(crate::settings::TabId::Materials) {
                self.settings.lists.insert(crate::settings::TabId::Materials, prefs);
                self.save_settings();
            }
        }
        ui.horizontal_wrapped(|ui| {
            crate::app::assetlist::count_label(ui, self.materials.visible.len(), all.len(), "materials");
            ui.separator();
            let (format, fix) = (self.settings.image_format, self.settings.normal_fix);
            let sel = self.materials.selected.as_ref().and_then(|n| all.iter().find(|m| &m.name == n).copied());
            let mut port_mat: Option<Material> = None;
            if ui.add_enabled(sel.is_some(), egui::Button::new("Export…")).on_hover_text(format!("Writes the material as JSON and its images as {}", format.label())).clicked() {
                if let (Some(m), Some(base)) = (sel, rfd::FileDialog::new().set_title("Folder for the material (a folder named after it is created inside)").pick_folder()) {
                    let dir = crate::export::named_dir(&base, &m.name);
                    self.finish_material_export(&[m], &dir, format, fix);
                }
            }
            if ui
                .add_enabled(sel.is_some() && self.project.workspace.is_some(), egui::Button::new("Port to Project"))
                .on_hover_text("Copy material JSON, decoded textures, and zone_source entry into the active Atlas project")
                .clicked()
                && let Some(m) = sel
            {
                port_mat = Some(m.clone());
            }
            if let Some(m) = port_mat {
                self.port_material_into_project(&m);
            }
            if ui.add_enabled(!self.materials.visible.is_empty(), egui::Button::new(format!("Export {} shown…", self.materials.visible.len()))).clicked() {
                if let Some(base) = rfd::FileDialog::new().set_title("Folder for the materials (a \"materials\" folder is created inside)").pick_folder() {
                    let dir = crate::export::named_dir(&base, "materials");
                    let list: Vec<&Material> = self.materials.visible.iter().map(|&i| all[i]).collect();
                    self.finish_material_export(&list, &dir, format, fix);
                }
            }
        });
        ui.separator();

        let sel = self.materials.selected.clone().and_then(|n| all.iter().find(|m| m.name == n).copied());
        egui::Panel::right("material_details").resizable(true).default_size(420.0).show(ui, |ui| super::fixed_panel_ui(ui, |ui| match sel {
            None => {
                ui.weak("Select a material.");
            }
            Some(m) => {
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::Label::new(egui::RichText::new(&m.name).heading()).wrap());
                    if ui.button("Copy name").clicked() {
                        ui.ctx().copy_text(m.name.clone());
                    }
                });
                if let Some(t) = &m.techset {
                    ui.weak(format!("techset {t}"));
                }
                if let Some(r) = m.render {
                    ui.label(r.describe());
                }
                ui.separator();
                for t in &m.textures {
                    ui.horizontal_wrapped(|ui| {
                        ui.weak(format!("{:<9}", semantic_name(t.semantic)));
                        match &t.image {
                            Some(img) => {
                                if ui.link(img).on_hover_text("Show in the Images mode").clicked() {
                                    self.filters.text = img.clone();
                                    self.applied = None;
                                    self.set_active_tab(crate::settings::TabId::Images);
                                }
                            }
                            None => {
                                ui.weak(format!("(hash {:08x})", t.hash));
                            }
                        }
                    });
                }
                if !m.constants.is_empty() {
                    ui.separator();
                    for (n, v) in &m.constants {
                        ui.weak(format!("{n}: {:.3} {:.3} {:.3} {:.3}", v[0], v[1], v[2], v[3]));
                    }
                }
            }
        }));
        let row_h = crate::app::assetlist::row_height(ui);
        let mut ctx_port: Option<Material> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, row_h, self.materials.visible.len(), |ui, range| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            for k in range {
                let Some(&mi) = self.materials.visible.get(k) else { continue };
                let Some(&m) = all.get(mi) else { continue };
                let text = format!("{:<54} {} images  {}", m.name, image_count(m), m.render.map_or(String::new(), |r| r.describe()));
                let resp = ui.selectable_label(self.materials.selected.as_deref() == Some(m.name.as_str()), egui::RichText::new(text).monospace());
                if resp.clicked() {
                    self.materials.selected = Some(m.name.clone());
                }
                resp.context_menu(|ui| {
                    if ui.button("Copy Name").clicked() {
                        ui.ctx().copy_text(m.name.clone());
                        ui.close();
                    }
                    if ui
                        .add_enabled(self.project.workspace.is_some(), egui::Button::new("Port to Project"))
                        .clicked()
                    {
                        ctx_port = Some(m.clone());
                        ui.close();
                    }
                });
            }
        });
        if let Some(m) = ctx_port {
            self.port_material_into_project(&m);
        }
    }

    fn port_material_into_project(&mut self, m: &Material) {
        let Some(ws) = &self.project.workspace else { return };
        let ifs = self.root.as_deref().and_then(crate::ifs::IfsStore::shared);
        match crate::porting::port_material_to_project(ws, m, self.catalog.as_deref(), ifs.as_deref()) {
            Ok(rep) => {
                let msg = format!(
                    "Ported {} ({} image(s) written, {} missing, {} manifest entry added)",
                    m.name, rep.images_ported, rep.images_missing, rep.manifest_entries_added
                );
                log::log(format!("porting: {msg}"));
                self.materials.message = Some(msg.clone());
                self.refresh_ported_materials();
                self.toast(super::ToastKind::Ok, msg);
            }
            Err(e) => {
                let msg = format!("Port failed: {e:#}");
                self.materials.message = Some(msg.clone());
                self.toast(super::ToastKind::Error, msg);
            }
        }
    }

    fn finish_material_export(&mut self, mats: &[&Material], dir: &Path, format: imgexport::ImageFormat, fix: imgexport::NormalFix) {
        let cat = self.catalog.clone();
        let msg = match export_materials(mats, cat.as_deref(), dir, format, fix) {
            Ok((m, i, miss)) => format!("{m} material(s) and {i} image(s) written to {}{}", dir.display(), if miss > 0 { format!("; {miss} image(s) not found in the Images tab's catalogue") } else { String::new() }),
            Err(e) => format!("{e:#}"),
        };
        log::log(format!("materials: {msg}"));
        self.materials.message = Some(msg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modelindex::Texture;

    #[test]
    fn a_material_describes_itself_as_json() {
        let m = Material {
            name: "wpn_ak47".into(),
            textures: vec![Texture { semantic: modelindex::SEMANTIC_COLOR, sampler: 1, hash: 7, image: Some("ak47_col".into()) }, Texture { semantic: modelindex::SEMANTIC_NORMAL, sampler: 1, hash: 8, image: None }],
            techset: Some("wc_lit".into()),
            render: None,
            constants: vec![("envMapParms".into(), [1.0, 0.0, 0.0, 0.0])],
        };
        let j = material_json(&m);
        assert_eq!(j["name"], "wpn_ak47");
        assert_eq!(j["textures"][0]["semantic"], "colour");
        assert_eq!(j["textures"][0]["image"], "ak47_col");
        assert!(j["textures"][1]["image"].is_null());
        assert_eq!(image_count(&m), 1);
        assert_eq!(prop(&m, "images"), Some(1.0));
        let dir = std::env::temp_dir().join(format!("atlas-mat-{}", std::process::id()));
        let (n, imgs, missing) = export_materials(&[&m], None, &dir, imgexport::ImageFormat::Png, imgexport::NormalFix::None).unwrap();
        assert_eq!((n, imgs, missing), (1, 0, 0));
        assert!(dir.join("materials/wpn_ak47.json").is_file());
        std::fs::remove_dir_all(&dir).ok();
    }
}
