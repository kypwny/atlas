//! The Animations tab: browse, search, inspect, and batch-export animations across CoDOL, IW3, IW4, IW5, and T6.

use super::App;
use crate::export::{self, Unit, cast, seanim, weapon, xanim_export};
use crate::model::Model;
use crate::modelindex::{MaterialState, Skeleton, SurfaceTextures};
use crate::modeltab::{ModelTab, PreviewModel};
use crate::pose;
use crate::source::Catalog;
use crate::viewer::{self, Camera, Cull, Shading, Viewer};
use crate::zone::iw_assets::ExtractedAnim;
use eframe::egui::{self, Color32};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};

enum AnimScanMsg {
    Batch(Vec<ExtractedAnim>),
    Done(Result<Vec<ExtractedAnim>, String>),
}

pub(super) struct AnimState {
    pub(super) anims: Vec<ExtractedAnim>,
    for_root: Option<PathBuf>,
    filter: String,
    applied: Option<(String, crate::settings::SortKey, crate::settings::SortDir, usize)>,
    visible: Vec<usize>,
    selected: Option<usize>,
    multi: BTreeSet<usize>,
    export_cast: bool,
    export_xanim: bool,
    export_seanim: bool,
    bake: bool,
    unit: Unit,
    scale: f32,
    pub(super) message: Option<String>,
    last_dir: Option<PathBuf>,
    progress: Arc<(AtomicUsize, AtomicUsize)>,
    rx: Option<(PathBuf, Receiver<AnimScanMsg>)>,
    export_rx: Option<Receiver<(bool, String, Option<PathBuf>)>>,
    preview: Preview,
}

impl Default for AnimState {
    fn default() -> Self {
        Self {
            anims: Vec::new(),
            for_root: None,
            filter: String::new(),
            applied: None,
            visible: Vec::new(),
            selected: None,
            multi: BTreeSet::new(),
            export_cast: true,
            export_xanim: false,
            export_seanim: false,
            bake: false,
            unit: Unit::Default,
            scale: 1.0,
            message: None,
            last_dir: None,
            progress: Arc::new(Default::default()),
            rx: None,
            export_rx: None,
            preview: Preview::new(),
        }
    }
}

impl AnimState {
    pub(super) fn is_busy(&self) -> bool {
        self.rx.is_some() || self.export_rx.is_some()
    }

    pub(super) fn is_scanning(&self) -> bool {
        self.rx.is_some()
    }

    pub(super) fn scan_progress(&self) -> (usize, usize) {
        (self.progress.0.load(Ordering::Relaxed), self.progress.1.load(Ordering::Relaxed))
    }

    pub(super) fn has_scanned_root(&self, root: Option<&std::path::Path>) -> bool {
        self.for_root.as_deref() == root
    }

    pub(super) fn reset(&mut self) {
        self.anims.clear();
        self.for_root = None;
        self.applied = None;
        self.visible.clear();
        self.selected = None;
        self.multi.clear();
        self.rx = None;
        self.export_rx = None;
        self.message = None;
        self.preview.reset();
    }
}

impl App {
    pub(super) fn start_anim_scan(&mut self) {
        let Some(root) = self.root.clone() else { return };
        if self.anims.rx.is_some() {
            return;
        }
        let progress = Arc::clone(&self.anims.progress);
        progress.0.store(0, Ordering::Relaxed);
        progress.1.store(0, Ordering::Relaxed);
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        self.anims.rx = Some((root.clone(), rx));
        self.anims.for_root = Some(root.clone());
        self.anims.anims.clear();
        self.anims.applied = None;
        self.anims.selected = None;
        self.anims.multi.clear();
        self.anims.message = None;
        let job = self.jobs.start("Loading animations");
        job.bind_atomics(Arc::clone(&progress));
        std::thread::spawn(move || {
            let _job = job;
            let tx_b = tx.clone();
            let ctx_b = ctx.clone();
            let r = weapon::collect_anims_with(&root, Some(&progress), &|batch| {
                let _ = tx_b.send(AnimScanMsg::Batch(batch.to_vec()));
                ctx_b.request_repaint();
            })
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(AnimScanMsg::Done(r));
            ctx.request_repaint();
        });
    }

    pub(super) fn poll_anims(&mut self, ctx: &egui::Context) {
        if let Some((scan_root, rx)) = &self.anims.rx {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
            let matches_root = self.root.as_ref() == Some(scan_root);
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
                    AnimScanMsg::Batch(batch) => {
                        if matches_root {
                            self.anims.anims.extend(batch);
                            self.anims.applied = None;
                        }
                    }
                    AnimScanMsg::Done(res) => {
                        finished = true;
                        if matches_root {
                            match res {
                                Ok(list) => {
                                    let sel_name = self.anims.selected.and_then(|i| self.anims.anims.get(i)).map(|a| a.name.clone());
                                    self.anims.message = Some(format!("Loaded {} animations", list.len()));
                                    self.anims.selected = sel_name.and_then(|n| list.iter().position(|a| a.name == n));
                                    self.anims.anims = list;
                                    self.anims.applied = None;
                                    self.anims.multi.clear();
                                }
                                Err(e) => self.anims.message = Some(e),
                            }
                        }
                    }
                }
            }
            if finished {
                self.anims.rx = None;
            }
        }
        if let Some(rx) = &self.anims.export_rx {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
            match rx.try_recv() {
                Ok((_ok, msg, dir)) => {
                    self.anims.export_rx = None;
                    self.anims.message = Some(msg);
                    if dir.is_some() {
                        self.anims.last_dir = dir;
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.anims.export_rx = None;
                    self.anims.message = Some("Animation export worker ended unexpectedly.".into());
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
    }

    fn refilter_anims(&mut self) {
        let prefs = self.settings.list_prefs(crate::settings::TabId::Animations).clone();
        let key = (self.anims.filter.clone(), prefs.sort, prefs.dir, self.anims.anims.len());
        if self.anims.applied.as_ref() == Some(&key) {
            return;
        }
        let mut query = prefs.clone();
        query.query = self.anims.filter.clone();
        let sort = prefs.sort;
        let visible = crate::app::assetlist::visible(
            self.anims.anims.len(),
            |i| self.anims.anims[i].name.as_str(),
            |i| match sort {
                crate::settings::SortKey::Rows => crate::app::assetlist::SortVal::Rows(self.anims.anims[i].anim.as_ref().map_or(0, |a| a.num_frames as u64 + 1)),
                _ => crate::app::assetlist::SortVal::Name(self.anims.anims[i].name.to_lowercase()),
            },
            &query,
        );
        self.anims.visible = visible;
        self.anims.applied = Some(key);
    }

    fn export_anims_batch(&mut self, indices: Vec<usize>) {
        if indices.is_empty() {
            return;
        }
        let Some(base) = rfd::FileDialog::new().set_title("Export animations (a named folder is created inside)").pick_folder() else { return };
        let label = if indices.len() == 1 { self.anims.anims.get(indices[0]).map(|a| a.name.clone()).unwrap_or_default() } else { "animations".to_string() };
        let dir = export::named_dir(&base, &label);
        let to_export: Vec<crate::anim::Animation> = indices
            .into_iter()
            .filter_map(|i| self.anims.anims.get(i).and_then(|a| a.anim.as_ref().ok().cloned()))
            .collect();
        if to_export.is_empty() {
            self.anims.message = Some("No decoded animations in selection".into());
            return;
        }
        let opts = export::Options {
            unit: self.anims.unit,
            scale: self.anims.scale,
            bake: self.anims.bake,
            ..Default::default()
        };
        let (do_cast, do_xa, do_sa) = (self.anims.export_cast, self.anims.export_xanim, self.anims.export_seanim);
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        self.anims.export_rx = Some(rx);
        let export_total = to_export.len();
        self.anims.message = Some(format!("Exporting {export_total} animations..."));
        let job = self.jobs.start(format!("Exporting animations ({export_total})"));
        job.set_progress(0, export_total);
        std::thread::spawn(move || {
            let _job = job;
            let res = (|| -> anyhow::Result<usize> {
                let xdir = dir.join("xanim");
                std::fs::create_dir_all(&xdir)?;
                let mut count = 0usize;
                for (idx, a) in to_export.iter().enumerate() {
                    let base: String = a.name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') { c } else { '_' }).collect();
                    let mut se = seanim::from_animation(a, None, 2.54 * opts.scale_centimeters());
                    if opts.bake {
                        seanim::bake(&mut se);
                    }
                    _job.set_progress(idx + 1, export_total);
                    if do_cast {
                        std::fs::write(xdir.join(format!("{base}.cast")), cast::write_animation(&se))?;
                        count += 1;
                    }
                    if do_sa {
                        std::fs::write(xdir.join(format!("{base}.seanim")), se.write())?;
                        count += 1;
                    }
                    if do_xa {
                        std::fs::write(xdir.join(format!("{base}.XANIM_EXPORT")), xanim_export::write(a, None, opts.scale_inches()))?;
                        count += 1;
                    }
                }
                Ok(count)
            })();
            let _ = tx.send(match res {
                Ok(n) => (true, format!("Wrote {n} animation file(s) to {}", dir.display()), Some(dir)),
                Err(e) => (false, format!("{e:#}"), None),
            });
            ctx.request_repaint();
        });
    }

    pub(super) fn anims_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.poll_anims(&ctx);
        if self.root.is_none() {
            crate::app::assetlist::empty_folder_state(ui, "Animations");
            return;
        }
        if self.anims.anims.is_empty() && self.anims.rx.is_none() && self.anims.for_root != self.root {
            self.start_anim_scan();
        }
        self.refilter_anims();

        egui::Panel::left("anim_list").resizable(true).default_size(340.0).show(ui, |ui| super::fixed_panel_ui(ui, |ui| {
            let row_size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(row_size, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(self.anims.rx.is_none(), egui::Button::new("Rescan").small()).clicked() {
                    self.start_anim_scan();
                }
            });
            {
                let mut prefs = self.settings.list_prefs(crate::settings::TabId::Animations).clone();
                prefs.query = std::mem::take(&mut self.anims.filter);
                crate::app::assetlist::controls(
                    ui,
                    crate::settings::TabId::Animations,
                    &mut prefs,
                    &[crate::settings::SortKey::Name, crate::settings::SortKey::Rows],
                    &mut self.focus_search,
                    &self.theme.icons,
                );
                self.anims.filter = prefs.query.clone();
                if prefs != *self.settings.list_prefs(crate::settings::TabId::Animations) {
                    self.settings.lists.insert(crate::settings::TabId::Animations, prefs);
                    self.save_settings();
                }
            }
            if self.anims.rx.is_some() {
                let d = self.anims.progress.0.load(Ordering::Relaxed);
                let t = self.anims.progress.1.load(Ordering::Relaxed);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(if t > 0 { format!("Scanning zones {d}/{t}…") } else { "Scanning zones…".into() });
                });
            } else if self.anims.anims.is_empty() {
                if let Some(msg) = &self.anims.message {
                    ui.colored_label(crate::app::extras::col(self.theme.colors.error), msg);
                } else {
                    ui.weak("0 animations");
                }
            } else {
                crate::app::assetlist::count_label(ui, self.anims.visible.len(), self.anims.anims.len(), &format!("animations ({} selected)", self.anims.multi.len()));
            }
            let mut clicked = None;
            let ctrl = ui.input(|i| i.modifiers.ctrl || i.modifiers.command);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, crate::app::assetlist::row_height(ui), self.anims.visible.len(), |ui, range| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                for row in range {
                    let idx = self.anims.visible[row];
                    let a = &self.anims.anims[idx];
                    let sel = self.anims.selected == Some(idx) || self.anims.multi.contains(&idx);
                    let label = match &a.anim {
                        Ok(dec) => format!("{}   {}f · {:.0}fps · {}b", a.name, dec.num_frames as usize + 1, dec.frame_rate, a.bone_count),
                        Err(_) => format!("{}   [decode error]", a.name),
                    };
                    if ui.selectable_label(sel, label).clicked() {
                        clicked = Some((idx, ctrl));
                    }
                }
            });
            if let Some((idx, multi)) = clicked {
                self.anims.selected = Some(idx);
                if multi {
                    if !self.anims.multi.remove(&idx) {
                        self.anims.multi.insert(idx);
                    }
                } else {
                    self.anims.multi.clear();
                    self.anims.multi.insert(idx);
                }
            }
        }));

        egui::Panel::right("anim_preview").resizable(true).default_size(440.0).show(ui, |ui| super::fixed_panel_ui(ui, |ui| self.anim_preview_ui(ui)));

        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.anims.export_cast, "Cast (.cast)");
                ui.checkbox(&mut self.anims.export_xanim, "XANIM_EXPORT");
                ui.checkbox(&mut self.anims.export_seanim, "SEAnim");
                ui.checkbox(&mut self.anims.bake, "Bake keys");
                egui::ComboBox::from_id_salt("anim_unit")
                    .selected_text(Unit::ALL.iter().find(|(u, _)| *u == self.anims.unit).map_or("", |(_, n)| *n))
                    .show_ui(ui, |ui| {
                        for (u, name) in Unit::ALL {
                            ui.selectable_value(&mut self.anims.unit, u, name);
                        }
                    });
                ui.add(egui::DragValue::new(&mut self.anims.scale).speed(0.01).range(0.0001..=1000.0));
                let any_fmt = self.anims.export_cast || self.anims.export_xanim || self.anims.export_seanim;
                let busy = self.anims.export_rx.is_some();
                if ui.add_enabled(!self.anims.multi.is_empty() && any_fmt && !busy, egui::Button::new("Export selected…")).clicked() {
                    let sel: Vec<usize> = self.anims.multi.iter().copied().collect();
                    self.export_anims_batch(sel);
                }
                if ui.add_enabled(!self.anims.visible.is_empty() && any_fmt && !busy, egui::Button::new("Export filtered…")).clicked() {
                    let vis = self.anims.visible.clone();
                    self.export_anims_batch(vis);
                }
                if let Some(dir) = &self.anims.last_dir {
                    if ui.button("Show in folder").clicked() {
                        super::workflow::reveal(dir);
                    }
                }
            });
            if let Some(msg) = &self.anims.message {
                ui.weak(msg);
            }
            ui.separator();

            let Some(sel) = self.anims.selected.and_then(|i| self.anims.anims.get(i)) else {
                ui.weak("Select an animation on the left (Ctrl+click to multi-select).");
                return;
            };
            ui.add(egui::Label::new(egui::RichText::new(&sel.name).heading()).wrap());
            ui.weak(format!("Zone: {}", sel.zone));
            match &sel.anim {
                Err(e) => {
                    ui.colored_label(crate::app::extras::col(self.theme.colors.error), format!("Decode error: {e}"));
                }
                Ok(a) => {
                    ui.label(format!(
                        "{} frames · {:.1} fps · looped: {} · type: {} · bones: {} · root motion: {}",
                        a.num_frames as usize + 1,
                        a.frame_rate,
                        a.looped,
                        a.asset_type,
                        a.tracks.len(),
                        if a.delta.is_some() { "yes" } else { "no" }
                    ));
                    ui.separator();
                    ui.columns(2, |cols| {
                        cols[0].strong(format!("Notetracks ({})", a.notifies.len()));
                        egui::ScrollArea::vertical().id_salt("anim_notes").max_height(260.0).show(&mut cols[0], |ui| {
                            for (name, t) in &a.notifies {
                                let fr = (t * a.num_frames as f32).round().max(0.0) as u32;
                                ui.monospace(format!("f{fr:<4}  {name}"));
                            }
                        });
                        cols[1].strong(format!("Bone tracks ({})", a.tracks.len()));
                        egui::ScrollArea::vertical().id_salt("anim_bones").max_height(260.0).show(&mut cols[1], |ui| {
                            for tr in &a.tracks {
                                ui.monospace(&tr.name);
                            }
                        });
                    });
                }
            }
        });
    }
}

/// The model an animation is being previewed on.
struct Posed {
    base: Model,
    posed: Model,
    weights: Vec<Vec<Vec<(u32, f32)>>>,
    skel: Skeleton,
    bind: Vec<pose::Xform>,
    visible: Vec<bool>,
    tex: Vec<SurfaceTextures>,
    states: Vec<Option<MaterialState>>,
    env: Vec<Option<[f32; 4]>>,
}

#[derive(Clone, Copy)]
struct Compat {
    cand: usize,
    matched: usize,
    total: usize,
    strong: bool,
}

/// The mini-viewer: which models the selected animation drives (by bone name), the chosen one, and playback.
struct Preview {
    cands: Vec<PreviewModel>,
    /// Precomputed sorted FNV-1a bone signatures parallel to `cands` for `O(n + m)` compatibility matching.
    cand_sigs: Vec<crate::rig::SkeletonSig>,
    /// Identity of the model index / zone models `cands` was made from.
    cand_key: usize,
    /// The animation `compat` was made for.
    compat_for: Option<usize>,
    /// Compatible candidates, best match first.
    compat: Vec<Compat>,
    filter: String,
    partial: bool,
    chosen: Option<usize>,
    model: Option<Posed>,
    error: Option<String>,
    viewer: Option<Viewer>,
    uploaded: bool,
    camera: Camera,
    playing: bool,
    looping: bool,
    speed: f32,
    frame: f32,
    prev_frame: f32,
    posed_frame: Option<f32>,
    apply_delta: bool,
    blend_anim: Option<usize>,
    blend_weight: f32,
    attach_tag: String,
    notetrack_map: pose::NotetrackMap,
    notetrack_log: Vec<pose::NotetrackEvent>,
    last_bones: Vec<pose::Xform>,
    want_scan: bool,
    want_index: bool,
    textured: bool,
    images: Option<Arc<Catalog>>,
    tex_requested: std::collections::HashSet<String>,
    tex_tx: std::sync::mpsc::Sender<(String, Result<crate::modeltex::TexImage, String>)>,
    tex_rx: Receiver<(String, Result<crate::modeltex::TexImage, String>)>,
}

impl Preview {
    fn new() -> Self {
        let (tex_tx, tex_rx) = channel();
        Self {
            textured: true,
            want_scan: false,
            want_index: false,
            images: None,
            tex_requested: Default::default(),
            tex_tx,
            tex_rx,
            cands: Vec::new(),
            cand_sigs: Vec::new(),
            cand_key: 0,
            compat_for: None,
            compat: Vec::new(),
            filter: String::new(),
            partial: false,
            chosen: None,
            model: None,
            error: None,
            viewer: None,
            uploaded: false,
            camera: Camera::default(),
            playing: true,
            looping: true,
            speed: 1.0,
            frame: 0.0,
            prev_frame: 0.0,
            posed_frame: None,
            apply_delta: false,
            blend_anim: None,
            blend_weight: 0.0,
            attach_tag: String::new(),
            notetrack_map: pose::NotetrackMap::default(),
            notetrack_log: Vec::new(),
            last_bones: Vec::new(),
        }
    }

    fn reset(&mut self) {
        self.cands.clear();
        self.cand_sigs.clear();
        self.cand_key = 0;
        self.compat_for = None;
        self.compat.clear();
        self.chosen = None;
        self.model = None;
        self.error = None;
        self.uploaded = false;
        self.frame = 0.0;
        self.prev_frame = 0.0;
        self.posed_frame = None;
        self.notetrack_log.clear();
        self.last_bones.clear();
        self.tex_requested.clear();
    }

    /// Works out which candidates the animation drives using precomputed [`crate::rig::SkeletonSig`]
    /// intersections (zero per-candidate lowercase String allocations).
    fn find_compatible(&mut self, anim: Option<&crate::anim::Animation>) {
        self.compat.clear();
        if let Some(a) = anim {
            let has_non_origin = a.tracks.iter().any(|t| !t.name.eq_ignore_ascii_case("tag_origin"));
            let anim_sig = if has_non_origin {
                crate::rig::SkeletonSig::from_names(
                    a.tracks
                        .iter()
                        .map(|t| t.name.as_str())
                        .filter(|n| !n.eq_ignore_ascii_case("tag_origin")),
                )
            } else {
                crate::rig::SkeletonSig::from_names(a.tracks.iter().map(|t| t.name.as_str()))
            };
            let total = anim_sig.sorted_hashes.len();
            let anim_had_origin = has_non_origin && a.tracks.len() > total;
            let origin_hash = crate::rig::bone_hash("tag_origin");
            if total > 0 {
                for (i, c) in self.cands.iter().enumerate() {
                    let Some(csig) = self.cand_sigs.get(i) else { continue };
                    let (matched, _) = anim_sig.match_against(csig);
                    if matched == 0 {
                        continue;
                    }
                    let anim_cover = matched as f32 / total as f32;
                    let model_has_origin = anim_had_origin && csig.sorted_hashes.binary_search(&origin_hash).is_ok();
                    let model_non_origin = csig.sorted_hashes.len().saturating_sub(usize::from(model_has_origin)).max(1);
                    let model_cover = matched as f32 / model_non_origin as f32;
                    let strong = anim_cover >= 0.5 || (matched >= 4 && model_cover >= 0.5);
                    self.compat.push(Compat { cand: i, matched, total, strong });
                    let _ = c;
                }
                let cands = &self.cands;
                self.compat.sort_by(|a, b| {
                    b.strong
                        .cmp(&a.strong)
                        .then_with(|| b.matched.cmp(&a.matched))
                        .then_with(|| cands[a.cand].bones.len().cmp(&cands[b.cand].bones.len()))
                        .then_with(|| cands[a.cand].name.to_ascii_lowercase().cmp(&cands[b.cand].name.to_ascii_lowercase()))
                });
            }
        }
        self.frame = 0.0;
        self.posed_frame = None;
        let keep = self.chosen.is_some_and(|c| self.compat.iter().any(|m| m.cand == c && (m.strong || self.partial)));
        if !keep {
            self.chosen = None;
            self.model = None;
        }
    }

    fn choose(&mut self, models: &ModelTab, cand: usize) {
        self.chosen = Some(cand);
        self.error = None;
        self.model = None;
        self.frame = 0.0;
        self.posed_frame = None;
        self.uploaded = false;
        match models.load_preview(&self.cands[cand]) {
            Ok(l) => {
                if let Some((lo, hi)) = l.model.bounds() {
                    self.camera.fit(lo, hi);
                }
                let visible = vec![true; l.model.surfaces.len()];
                self.model = Some(Posed { tex: l.tex, states: l.states, env: l.env, weights: l.weights, bind: pose::bind_pose(&l.skel), visible, posed: l.model.clone(), base: l.model, skel: l.skel });
            }
            Err(e) => self.error = Some(e),
        }
    }

    /// Starts decoding the images the model's surfaces use that the viewer does not have yet, and uploads those that
    /// have arrived.
    fn load_textures(
        &mut self,
        ctx: &egui::Context,
        ifs_store: Option<Arc<crate::ifs::IfsStore>>,
    ) {
        while let Ok((name, r)) = self.tex_rx.try_recv() {
            if let (Ok(img), Some(v)) = (&r, &mut self.viewer) {
                v.upload_texture(&name, img);
            }
        }
        let (Some(viewer), Some(m)) = (self.viewer.as_ref(), self.model.as_ref()) else { return };
        let images = self.images.clone();
        if !self.textured || (images.is_none() && ifs_store.is_none()) {
            return;
        }
        let mut wanted: Vec<String> = m
            .tex
            .iter()
            .flat_map(|t| [&t.color, &t.normal, &t.spec])
            .flatten()
            .map(|n| n.to_ascii_lowercase())
            .collect();
        wanted.sort();
        wanted.dedup();
        wanted.retain(|key| !viewer.has_texture(key) && self.tex_requested.insert(key.clone()));
        if wanted.is_empty() {
            return;
        }
        if let Some(ifs) = &ifs_store {
            wanted.sort_by_key(|k| {
                let clean = k.strip_prefix(',').unwrap_or(k);
                ifs.resolve_image(clean).map_or(usize::MAX, |(a, _)| a)
            });
        }
        let (tx, ctx) = (self.tex_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            for key in wanted {
                let r = crate::modeltex::load_image_or_ifs(images.as_deref(), ifs_store.as_deref(), &key)
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send((key, r));
                ctx.request_repaint();
            }
        });
    }
}

impl App {
    /// The mini-viewer: every model whose skeleton the selected animation drives, and the animation playing on the
    /// chosen one.
    fn anim_preview_ui(&mut self, ui: &mut egui::Ui) {
        self.models.poll_background(ui.ctx());
        self.anim_preview_inner(ui);
        if std::mem::take(&mut self.anims.preview.want_scan) {
            self.models.start_zone_scan();
        }
        if std::mem::take(&mut self.anims.preview.want_index) {
            self.models.build_index();
        }
    }

    fn anim_preview_inner(&mut self, ui: &mut egui::Ui) {
        let state = self.wgpu_state.clone();
        let style = self.settings.camera_style;
        let index_key = self.models.preview_key();
        let sel = self.anims.selected;
        let models = &self.models;
        let AnimState { anims, preview: pv, .. } = &mut self.anims;
        if pv.cand_key != index_key {
            pv.reset();
            pv.cands = models.preview_models();
            pv.cand_sigs = pv
                .cands
                .iter()
                .map(|c| crate::rig::SkeletonSig::from_names(c.bones.iter().map(String::as_str)))
                .collect();
            pv.cand_key = index_key;
        }
        let anim = sel.and_then(|i| anims.get(i)).and_then(|e| e.anim.as_ref().ok());
        let blend_target = pv.blend_anim.and_then(|i| anims.get(i)).and_then(|e| e.anim.as_ref().ok());
        if pv.compat_for != sel {
            pv.compat_for = sel;
            pv.notetrack_log.clear();
            pv.prev_frame = 0.0;
            pv.find_compatible(anim);
            if pv.chosen.is_none() {
                if let Some(best) = pv.compat.first().filter(|m| m.strong) {
                    pv.choose(models, best.cand);
                }
            }
        }

        ui.strong("Preview");
        let Some(sel_name) = sel.and_then(|i| anims.get(i)).map(|e| e.name.clone()) else {
            ui.weak("Select an animation to see the models it can play on.");
            return;
        };
        let Some(anim) = anim else {
            ui.weak("This animation did not decode.");
            return;
        };
        if pv.cands.is_empty() {
            if models.zone_scan_running() {
                let (d, t) = models.zone_scan_progress();
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(if t > 0 { format!("Scanning zone models {d}/{t}…") } else { "Scanning zone models…".into() });
                });
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
            } else if models.index_building() {
                let (d, t) = models.index_build_progress();
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(if t > 0 { format!("Building model index {d}/{t}…") } else { "Building model index…".into() });
                });
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
            } else if models.can_scan_zone_models() {
                ui.weak("This game's models live in its zones. Scan them once to index skeletons for preview.");
                if ui.button("Scan zone models").clicked() {
                    pv.want_scan = true;
                }
            } else if models.can_build_index() {
                ui.weak("Build the model index once so Atlas knows each model's skeleton.");
                if ui.button("Build model index").clicked() {
                    pv.want_index = true;
                }
            } else {
                ui.weak("No skeletons known. Open the Models tab and build or load the model index, so Atlas knows each model's bones.");
            }
            return;
        }
        let shown: Vec<Compat> = {
            let words: Vec<String> = pv.filter.split_whitespace().map(str::to_lowercase).collect();
            pv.compat
                .iter()
                .copied()
                .filter(|m| (pv.partial || m.strong) && words.iter().all(|w| pv.cands[m.cand].name.to_ascii_lowercase().contains(w.as_str())))
                .collect()
        };
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut pv.filter).hint_text("filter models…").desired_width(180.0));
            ui.checkbox(&mut pv.partial, "Partial matches").on_hover_text("Also list models that share only a few bones with this animation");
        });
        ui.weak(format!("{} models fit {sel_name} ({} bones driven)", shown.len(), anim.tracks.len()));
        let mut picked = None;
        egui::ScrollArea::vertical().id_salt("anim_models").max_height(150.0).auto_shrink([false, false]).show_rows(ui, crate::app::assetlist::row_height(ui), shown.len(), |ui, range| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            for row in range {
                let m = shown[row];
                let label = if m.matched == m.total {
                    pv.cands[m.cand].name.clone()
                } else {
                    format!("{}   {}/{}b", pv.cands[m.cand].name, m.matched, m.total)
                };
                if ui.selectable_label(pv.chosen == Some(m.cand), label).clicked() {
                    picked = Some(m.cand);
                }
            }
        });
        if let Some(ci) = picked {
            pv.choose(models, ci);
        }
        ui.separator();

        let last = anim.num_frames as f32;
        let mut renderer_changed = false;
        ui.horizontal_wrapped(|ui| {
            if ui.button(if pv.playing { "⏸" } else { "▶" }).clicked() {
                pv.playing = !pv.playing;
            }
            ui.checkbox(&mut pv.looping, "Loop");
            if ui.checkbox(&mut pv.apply_delta, "Root motion").on_hover_text("Apply anim.delta displacement on the reference grid").changed() {
                pv.posed_frame = None;
            }
            if ui.checkbox(&mut pv.textured, "Textures").changed() {
                pv.uploaded = false;
            }
            ui.add(egui::DragValue::new(&mut pv.speed).speed(0.01).range(0.05..=4.0).prefix("×"));
            renderer_changed |= viewer::renderer_dropdown_ui(
                ui,
                "anim_renderer",
                &mut self.settings.renderer,
                pv.viewer.as_mut(),
            );
            if ui.small_button("Reset view").clicked() {
                if let Some((lo, hi)) = pv.model.as_ref().and_then(|m| m.base.bounds()) {
                    pv.camera.fit(lo, hi);
                }
            }
        });
        // Animation blend & bone-tag attachment preview controls
        egui::CollapsingHeader::new("Blend, Tags & Notetrack Dispatch").default_open(false).show(ui, |ui| {
            let blend_label = pv.blend_anim.and_then(|i| anims.get(i)).map(|a| a.name.as_str()).unwrap_or("None");
            ui.horizontal(|ui| {
                ui.label("Blend:");
                egui::ComboBox::from_id_salt("anim_blend_combo").selected_text(blend_label).show_ui(ui, |ui| {
                    if ui.selectable_label(pv.blend_anim.is_none(), "None").clicked() {
                        pv.blend_anim = None;
                        pv.blend_weight = 0.0;
                        pv.posed_frame = None;
                    }
                    for (i, a) in anims.iter().enumerate().take(64) {
                        if a.anim.is_ok() && ui.selectable_label(pv.blend_anim == Some(i), &a.name).clicked() {
                            pv.blend_anim = Some(i);
                            if pv.blend_weight == 0.0 {
                                pv.blend_weight = 0.5;
                            }
                            pv.posed_frame = None;
                        }
                    }
                });
            });
            if pv.blend_anim.is_some() {
                if ui.add(egui::Slider::new(&mut pv.blend_weight, 0.0..=1.0).text("weight")).changed() {
                    pv.posed_frame = None;
                }
            }
            if let Some(m) = &pv.model {
                ui.horizontal(|ui| {
                    ui.label("Tag:");
                    let selected_tag = if pv.attach_tag.is_empty() { "None" } else { pv.attach_tag.as_str() };
                    egui::ComboBox::from_id_salt("anim_tag_combo").selected_text(selected_tag).show_ui(ui, |ui| {
                        if ui.selectable_label(pv.attach_tag.is_empty(), "None").clicked() {
                            pv.attach_tag.clear();
                        }
                        for name in &m.skel.names {
                            if ui.selectable_label(pv.attach_tag.eq_ignore_ascii_case(name), name).clicked() {
                                pv.attach_tag = name.clone();
                            }
                        }
                    });
                });
                if !pv.attach_tag.is_empty() {
                    if let Some(xf) = pose::bone_world_xform(&m.skel, &pv.last_bones, &pv.attach_tag) {
                        ui.monospace(format!("{} pos ({:.2}, {:.2}, {:.2})", pv.attach_tag, xf.pos.x, xf.pos.y, xf.pos.z));
                    }
                }
            }
            if anim.delta.is_some() {
                let d = pose::delta_at(anim, pv.frame);
                ui.monospace(format!("delta ({:.2}, {:.2}, {:.2})", d.pos.x, d.pos.y, d.pos.z));
            }
            if !pv.notetrack_log.is_empty() {
                ui.horizontal(|ui| {
                    ui.strong(format!("Fired notetracks ({})", pv.notetrack_log.len()));
                    if ui.small_button("Clear").clicked() {
                        pv.notetrack_log.clear();
                    }
                });
                for ev in pv.notetrack_log.iter().rev().take(6) {
                    let mut extra = String::new();
                    if let Some(s) = &ev.sound {
                        extra.push_str(&format!(" sfx:{s}"));
                    }
                    if let Some(f) = &ev.fx {
                        extra.push_str(&format!(" fx:{f}"));
                    }
                    if let Some(t) = &ev.tag {
                        extra.push_str(&format!(" @{t}"));
                    }
                    ui.monospace(format!("f{:5.1} {}{extra}", ev.frame, ev.name));
                }
            }
        });
        ui.scope(|ui| {
            ui.spacing_mut().slider_width = (ui.available_width() - 125.0).max(40.0);
            ui.add(egui::Slider::new(&mut pv.frame, 0.0..=last.max(1.0)).fixed_decimals(1).text("frame"));
        });
        if pv.playing && pv.model.is_some() {
            let dt = ui.input(|i| i.stable_dt).min(0.1);
            let prev = pv.frame;
            pv.frame += dt * anim.frame_rate * pv.speed;
            if pv.frame > last {
                if pv.looping && last > 0.0 {
                    pv.frame %= last;
                } else {
                    pv.frame = last;
                    pv.playing = false;
                }
            }
            if last > 0.0 && !anim.notifies.is_empty() {
                let hits = pose::crossed_notetracks(&anim.notifies, prev / last, pv.frame / last, pv.looping);
                for (name, t) in hits {
                    pv.notetrack_log.push(pv.notetrack_map.resolve(&name, t, anim.num_frames));
                    if pv.notetrack_log.len() > 64 {
                        pv.notetrack_log.remove(0);
                    }
                }
            }
            pv.prev_frame = prev;
            ui.ctx().request_repaint();
        }

        if let Some(e) = &pv.error {
            ui.colored_label(crate::app::extras::col(self.theme.colors.error), e);
        }
        let (resp, size) = viewer::viewport_rect(ui);
        let rect = resp.rect;
        viewer::camera_input(ui, &resp, rect.height(), &mut pv.camera, style, 1.0);
        if pv.viewer.is_none() {
            pv.viewer = state.as_ref().map(Viewer::new);
            if let Some(v) = &mut pv.viewer {
                v.set_chrome(&self.render_chrome);
            }
            pv.uploaded = false;
        }
        pv.images = models.images();
        let ifs_store = self.root.as_deref().and_then(crate::ifs::IfsStore::shared);
        pv.load_textures(ui.ctx(), ifs_store);
        let mut tex = None;
        if let (Some(v), Some(m)) = (&mut pv.viewer, &mut pv.model) {
            v.set_backend(self.settings.renderer);
            if !pv.uploaded {
                if pv.textured {
                    v.set_model(Some(&m.base), &m.tex, &m.states, &m.env);
                } else {
                    v.set_model(Some(&m.base), &[], &[], &[]);
                }
                pv.uploaded = true;
                pv.posed_frame = None;
            }
            if pv.posed_frame != Some(pv.frame) {
                let bones = if let Some(b) = blend_target {
                    let b_last = (b.num_frames as f32).max(1.0);
                    let b_frame = (pv.frame / last.max(1.0)) * b_last;
                    pose::pose_blend(&m.skel, anim, pv.frame, b, b_frame, pv.blend_weight)
                } else {
                    pose::pose_with_delta(&m.skel, anim, pv.frame, pv.apply_delta)
                };
                pose::skin_into(&mut m.posed, &m.base, &m.weights, &m.bind, &bones);
                pv.last_bones = bones;
                v.update_pose(&m.posed);
                pv.posed_frame = Some(pv.frame);
            }
            v.set_features(true, true);
            tex = if pv.textured { v.render(size, &pv.camera, Shading::Textured, Cull::Material, false, &m.visible) } else { v.render(size, &pv.camera, Shading::Lit, Cull::None, false, &m.visible) };
        }
        match tex {
            Some(id) => {
                ui.painter().image(id, rect, egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0)), Color32::WHITE);
            }
            None => {
                ui.painter().rect_filled(rect, 0.0, crate::app::extras::rgb(self.theme.markers.viewport_bg));
                let msg = if pv.viewer.is_none() { "The GPU renderer is not available" } else { "Pick a model above" };
                ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, msg, egui::FontId::proportional(15.0), crate::app::extras::col(self.theme.colors.muted));
            }
        }
        if renderer_changed {
            self.save_settings();
        }
    }
}