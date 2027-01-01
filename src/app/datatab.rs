//! The Data tab: the game's string tables, weapons, localised strings and raw files, read from every zone of the open
//! folder (the same collection `atlas --exportdata` writes), browsable and exportable as CSV, JSON and files.

use super::App;
use crate::data::{GameData, Table};
use crate::log;
use eframe::egui;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Kind {
    #[default]
    Tables,
    Weapons,
    Strings,
    Files,
}

#[derive(Default)]
pub(super) struct DataState {
    data: Option<Arc<GameData>>,
    for_root: Option<PathBuf>,
    kind: Kind,
    filter: String,
    selected: Option<String>,
    /// Weapon tables, built once per load (full and summary, per layout).
    weapons: Vec<(&'static str, Table, Table)>,
    full: bool,
    pub(super) message: Option<String>,
    progress: Arc<(AtomicUsize, AtomicUsize)>,
    pub(super) rx: Option<Receiver<Result<GameData, String>>>,
    /// The filter and source sizes the name lists below were made for.
    applied: Option<(String, u8, usize, usize, usize)>,
    filtered_tables: Vec<String>,
    filtered_files: Vec<String>,
    filtered_strings: Vec<String>,
    /// Editable text buffer for the selected rawfile (`.gsc`, `.csc`, `.vision`, `.csv`, `.menu`).
    edit_for: Option<String>,
    edit_buf: String,
    lint_summary: Option<String>,
}

fn grid(ui: &mut egui::Ui, t: &Table, limit: usize) {
    let rows = t.rows.min(limit);
    egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
        egui::Grid::new(("data-grid", &t.name)).striped(true).num_columns(t.columns.max(1)).show(ui, |ui| {
            for r in 0..rows {
                for c in 0..t.columns {
                    let v = t.cell(r, c);
                    if r == 0 {
                        ui.strong(v);
                    } else {
                        ui.label(egui::RichText::new(v).monospace());
                    }
                }
                ui.end_row();
            }
        });
    });
    if t.rows > limit {
        ui.weak(format!("first {limit} of {} rows; export for all", t.rows));
    }
}

impl App {
    fn start_data_job(&mut self) {
        let Some(root) = self.root.clone() else { return };
        let (tx, rx) = channel();
        let progress = self.data.progress.clone();
        progress.0.store(0, Ordering::Relaxed);
        progress.1.store(0, Ordering::Relaxed);
        self.data.rx = Some(rx);
        self.data.for_root = Some(root.clone());
        self.data.message = None;
        let job = self.jobs.start("Loading data zones");
        job.bind_atomics(Arc::clone(&progress));
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _job = job;
            let r = crate::data::collect(&root, Some(&progress)).map_err(|e| format!("{e:#}"));
            let _ = tx.send(r);
            ctx.request_repaint();
        });
    }

    pub(super) fn poll_data(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.data.rx else { return };
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
        let result = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.data.rx = None;
                self.data.message = Some("Data loader worker ended unexpectedly.".into());
                return;
            }
        };
        self.data.rx = None;
        match result {
            Ok(d) => {
                log::log(format!("data: {} zones read, {} tables, {} strings, {} raw files, {} weapons", d.zones_read, d.tables.len(), d.localize.len(), d.rawfiles.len(), d.weapons.len() + d.schema_weapons.len()));
                self.data.weapons = d.weapon_grids();
                self.data.data = Some(Arc::new(d));
            }
            Err(e) => {
                log::log(format!("data: {e}"));
                self.data.message = Some(e);
            }
        }
    }

    pub(super) fn data_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.poll_data(&ctx);
        if self.root.is_none() {
            crate::app::assetlist::empty_folder_state(ui, "Data");
            return;
        }
        // read the folder's data the first time the tab is shown, and again when the folder changes
        if self.data.rx.is_none() && (self.data.for_root != self.root) {
            self.data.data = None;
            self.data.weapons.clear();
            self.data.selected = None;
            self.start_data_job();
        }
        let busy = self.data.rx.is_some();
        {
            let mut prefs = self.settings.list_prefs(crate::settings::TabId::Data).clone();
            prefs.query = std::mem::take(&mut self.data.filter);
            crate::app::assetlist::controls(ui, crate::settings::TabId::Data, &mut prefs, &[crate::settings::SortKey::Name], &mut self.focus_search, &self.theme.icons);
            self.data.filter = prefs.query.clone();
            if prefs != *self.settings.list_prefs(crate::settings::TabId::Data) {
                self.settings.lists.insert(crate::settings::TabId::Data, prefs);
                self.save_settings();
            }
        }
        ui.horizontal_wrapped(|ui| {
            for (k, label) in [(Kind::Tables, "String tables"), (Kind::Weapons, "Weapons"), (Kind::Strings, "Localised text"), (Kind::Files, "Raw files")] {
                ui.selectable_value(&mut self.data.kind, k, label);
            }
            ui.separator();
            if self.data.kind == Kind::Weapons {
                ui.checkbox(&mut self.data.full, "every field").on_hover_text("All fields with a known place in the weapon record, not just the main stats");
            }
            ui.separator();
            if ui.add_enabled(self.data.data.is_some() && !busy, egui::Button::new("Export all…").small()).on_hover_text("Writes string tables as CSV, localised text as CSV and JSON, raw files and the weapon tables to a folder").clicked() {
                if let (Some(base), Some(d)) = (rfd::FileDialog::new().set_title("Export the data tables to (a \"data\" folder is created inside)").pick_folder(), self.data.data.clone()) {
                    let out = crate::export::named_dir(&base, "data");
                    let r = d.write(&out);
                    let m = match r {
                        Ok(()) => format!("written to {}", out.display()),
                        Err(e) => format!("{}: {e}", out.display()),
                    };
                    log::log(format!("data: {m}"));
                    self.data.message = Some(m);
                }
            }
            if ui.add_enabled(!busy, egui::Button::new("Read again").small()).clicked() {
                self.data.for_root = None;
            }
            if busy {
                let (done, total) = (self.data.progress.0.load(Ordering::Relaxed), self.data.progress.1.load(Ordering::Relaxed));
                ui.spinner();
                ui.weak(format!("reading zones {done} / {total}"));
            }
        });
        ui.separator();
        let Some(data) = self.data.data.clone() else { return };
        let words: Vec<String> = self.data.filter.split_whitespace().map(str::to_lowercase).collect();
        let matches = |s: &str| words.iter().all(|w| s.to_ascii_lowercase().contains(w));
        let key = (self.data.filter.clone(), self.data.kind as u8, data.tables.len(), data.rawfiles.len(), data.localize.len());
        if self.data.applied.as_ref() != Some(&key) {
            self.data.filtered_tables = data.tables.keys().filter(|n| matches(n)).cloned().collect();
            self.data.filtered_files = data.rawfiles.keys().filter(|n| matches(n)).cloned().collect();
            self.data.filtered_strings = data.localize.iter().filter(|(k, (t, _))| matches(k) || matches(t)).map(|(k, _)| k.clone()).collect();
            self.data.applied = Some(key);
        }
        match self.data.kind {
            Kind::Tables => {
                let names = self.data.filtered_tables.clone();
                if self.data.selected.as_ref().is_none_or(|s| !data.tables.contains_key(s)) {
                    self.data.selected = names.iter().find(|n| data.tables[*n].rows > 1).or(names.first()).map(|n| (*n).clone());
                }
                ui.columns(2, |cols| {
                    egui::ScrollArea::vertical().id_salt("data-names").auto_shrink([false, false]).show(&mut cols[0], |ui| {
                        for n in &names {
                            let t = &data.tables[n];
                            let label = format!("{}   ({}x{})", t.name, t.columns, t.rows);
                            if ui.selectable_label(self.data.selected.as_deref() == Some(n.as_str()), label).clicked() {
                                self.data.selected = Some((*n).clone());
                            }
                        }
                    });
                    if let Some(t) = self.data.selected.as_ref().and_then(|n| data.tables.get(n)) {
                        cols[1].weak(format!("{} - from {}", t.name, t.zone));
                        grid(&mut cols[1], t, 400);
                    }
                });
            }
            Kind::Weapons => {
                if self.data.weapons.is_empty() {
                    ui.label("No weapon records were read (the folder's weapon layout is not known).");
                }
                let weapons = std::mem::take(&mut self.data.weapons);
                for (tag, full, short) in &weapons {
                    let t = if self.data.full { full } else { short };
                    // filter rows by name or display text
                    let rows: Vec<usize> = (1..t.rows).filter(|&r| matches(&format!("{} {}", t.cell(r, 0), t.cell(r, 2)))).collect();
                    ui.weak(format!("{tag} layout: {} of {} weapons", rows.len(), t.rows - 1));
                    let mut view = Table { name: format!("{}-view", t.name), zone: String::new(), columns: t.columns, rows: 1 + rows.len(), cells: Vec::new() };
                    view.cells.extend((0..t.columns).map(|c| t.cell(0, c).to_string()));
                    for r in rows {
                        view.cells.extend((0..t.columns).map(|c| t.cell(r, c).to_string()));
                    }
                    grid(ui, &view, 600);
                }
                self.data.weapons = weapons;
            }
            Kind::Strings => {
                let keys = self.data.filtered_strings.clone();
                ui.weak(format!("{} of {} strings", keys.len(), data.localize.len()));
                let row_h = ui.text_style_height(&egui::TextStyle::Body) + 4.0;
                egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, row_h, keys.len(), |ui, range| {
                    for i in range {
                        let (text, zone) = &data.localize[&keys[i]];
                        ui.label(egui::RichText::new(format!("{:<44} {}   [{zone}]", keys[i], text.replace('\n', " | "))).monospace());
                    }
                });
            }
            Kind::Files => {
                let names = self.data.filtered_files.clone();
                ui.columns(2, |cols| {
                    egui::ScrollArea::vertical().id_salt("data-files").auto_shrink([false, false]).show(&mut cols[0], |ui| {
                        for n in &names {
                            let f = &data.rawfiles[n];
                            if ui.selectable_label(self.data.selected.as_deref() == Some(n.as_str()), format!("{}   ({} bytes)", f.name, f.bytes.len())).clicked() {
                                self.data.selected = Some((*n).clone());
                            }
                        }
                    });
                    if let Some(f) = self.data.selected.as_ref().and_then(|n| data.rawfiles.get(n)) {
                        if self.data.edit_for.as_deref() != Some(f.name.as_str()) {
                            self.data.edit_for = Some(f.name.clone());
                            self.data.edit_buf = String::from_utf8_lossy(&f.bytes[..f.bytes.len().min(120_000)]).into_owned();
                            self.data.lint_summary = None;
                        }
                        let is_script = f.name.to_ascii_lowercase().ends_with(".gsc")
                            || f.name.to_ascii_lowercase().ends_with(".csc");
                        let has_proj = self.project.workspace.is_some();
                        cols[1].horizontal_wrapped(|ui| {
                            ui.weak(format!("{} · {}", f.name, f.zone));
                            if is_script && ui.small_button("Lint GSC").clicked() {
                                let rep = crate::gsc::lint_gsc(
                                    std::path::Path::new(&f.name),
                                    &self.data.edit_buf,
                                    crate::gsc::GscDialect::Codol319,
                                );
                                if rep.diagnostics.is_empty() {
                                    self.data.lint_summary = Some("[OK] 0 syntax/lint issues".into());
                                } else {
                                    let lines: Vec<String> = rep
                                        .diagnostics
                                        .iter()
                                        .take(8)
                                        .map(|d| format!("L{}: {}", d.line, d.message))
                                        .collect();
                                    self.data.lint_summary = Some(format!(
                                        "{} error(s), {} warning(s):\n{}",
                                        rep.errors(),
                                        rep.warnings(),
                                        lines.join("\n")
                                    ));
                                }
                            }
                            if has_proj
                                && ui
                                    .small_button("Save to Project raw/")
                                    .on_hover_text("Write edited override into active project's raw/ folder")
                                    .clicked()
                                && let Some(ws) = &self.project.workspace
                            {
                                let rel = f.name.replace('\\', "/");
                                let rel = rel.trim_start_matches('/');
                                if !rel.contains("..") {
                                    let dest = ws.root.join(&ws.project.paths.raw).join(rel);
                                    let res = dest
                                        .parent()
                                        .map_or(Ok(()), std::fs::create_dir_all)
                                        .and_then(|()| std::fs::write(&dest, self.data.edit_buf.as_bytes()));
                                    match res {
                                        Ok(()) => self.data.message = Some(format!("Saved override -> {}", dest.display())),
                                        Err(e) => self.data.message = Some(format!("Save failed: {e}")),
                                    }
                                }
                            }
                            if ui.small_button("Save As…").clicked()
                                && let Some(out) = rfd::FileDialog::new()
                                    .set_file_name(f.name.rsplit(['/', '\\']).next().unwrap_or("rawfile.txt"))
                                    .save_file()
                            {
                                match std::fs::write(&out, self.data.edit_buf.as_bytes()) {
                                    Ok(()) => self.data.message = Some(format!("Saved -> {}", out.display())),
                                    Err(e) => self.data.message = Some(format!("Save failed: {e}")),
                                }
                            }
                        });
                        if let Some(lint) = &self.data.lint_summary {
                            cols[1].label(egui::RichText::new(lint).monospace().small());
                        }
                        egui::ScrollArea::both().id_salt("data-file-text").auto_shrink([false, false]).show(&mut cols[1], |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut self.data.edit_buf)
                                    .font(egui::TextStyle::Monospace)
                                    .desired_width(f32::INFINITY),
                            );
                        });
                    }
                });
            }
        }
    }
}
