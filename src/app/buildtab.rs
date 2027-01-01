//! Docked `5. Build & Zone` SDK workspace:
//! - Left dock: Project switcher, Build Targets, Porting Source Installs
//! - Central stage:
//!   1. `Manifest & Closure` (live `.zone` manifest editor + `ZoneManifest::parse` audit + `ported.csv` closure)
//!   2. `Techset & Format Remapper` (declarative `CoDOL` 3.19 `v461` material techset mapper for ported assets)
//!   3. `Fastfile Unlinker & Zone Diff` (background-threaded `.ff` inspector, unlinker, rebuilder & stock-vs-built diff)
//! - Right dock: Project paths, staging, validation checklist, and one-click Check / Dry-Run / Build & Stage actions.

use super::{App, ToastKind, drawer, extras, fixed_panel_ui, infer_game_root, workflow};
use crate::porting::{self, PortedMaterialEntry};
use crate::project::{BuildTarget, PROJECT_FILE, Severity, SourceInstall, TargetGame, TargetKind, Workspace};
use crate::settings::SdkWorkspace;
use crate::zone::backend::TargetBackend;
use crate::zone::linker::{BuildOptions, ZoneManifest};
use eframe::egui;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum BuildCenterTab {
    #[default]
    ManifestClosure,
    TechsetRemap,
    UnlinkerDiff,
}

impl BuildCenterTab {
    const ALL: [(Self, &'static str); 3] = [
        (Self::ManifestClosure, "Manifest & Closure"),
        (Self::TechsetRemap, "Techset Remapper"),
        (Self::UnlinkerDiff, "Unlinker & Zone Diff"),
    ];
}

pub(super) struct ProjectBuildOutcome {
    pub(super) ok: bool,
    pub(super) summary: String,
    pub(super) toast: String,
    pub(super) issues: Vec<crate::zone::backend::ValidationIssue>,
    pub(super) open_problems: bool,
}

pub(super) struct BuildZoneState {
    pub(super) center_tab: BuildCenterTab,
    pub(super) left_width: f32,
    pub(super) right_width: f32,
    pub(super) selected_target: usize,
    manifest_loaded_for: Option<PathBuf>,
    manifest_buf: String,
    manifest_dirty: bool,
    ported_mats: Vec<PortedMaterialEntry>,
    ported_loaded_root: Option<PathBuf>,
    pub(super) ff_primary: Option<PathBuf>,
    pub(super) ff_compare: Option<PathBuf>,
    pub(super) unlink_dir: Option<PathBuf>,
    pub(super) unlink_report: Option<String>,
    pub(super) closure_issues: Vec<crate::zone::backend::ValidationIssue>,
    worker_rx: Option<Receiver<Result<String, String>>>,
    build_rx: Option<Receiver<ProjectBuildOutcome>>,
}

impl Default for BuildZoneState {
    fn default() -> Self {
        Self {
            center_tab: BuildCenterTab::ManifestClosure,
            left_width: 300.0,
            right_width: 340.0,
            selected_target: 0,
            manifest_loaded_for: None,
            manifest_buf: String::new(),
            manifest_dirty: false,
            ported_mats: Vec::new(),
            ported_loaded_root: None,
            ff_primary: None,
            ff_compare: None,
            unlink_dir: None,
            unlink_report: None,
            closure_issues: Vec::new(),
            worker_rx: None,
            build_rx: None,
        }
    }
}

enum DeferredBuildOp {
    OpenProjectDialog,
    OpenProjectPath(PathBuf),
    CreateProject,
    CloseProject,
    Validate,
    CheckClosure,
    DryRunAll,
    BuildModFf,
    BuildUsermap,
    StageForR1xo,
    BuildAll,
    BuildOne(String),
    RemoveTarget(String),
    AddTarget,
    ToggleSource(usize, bool),
    RemoveSource(String),
    AddSource,
    BrowseFolder(PathBuf),
    PickBaseGame,
    PickStageDir,
    ClearStageDir,
    SaveManifest(PathBuf, String),
    ApplySingleTechset(PathBuf, String),
    AutoRemapAllCodol,
    InspectOrDiffFastfile,
    UnlinkFastfile,
    RebuildUnlinkedZone,
}

impl App {
    pub(super) fn poll_build_zone(&mut self) {
        if let Some(rx) = &self.build_zone.build_rx {
            match rx.try_recv() {
                Ok(out) => {
                    self.build_zone.build_rx = None;
                    self.project.last_build = Some(out.summary.clone());
                    self.build_zone.closure_issues = out.issues;
                    crate::log::log(&out.summary);
                    if out.open_problems {
                        self.drawer.open_tab(drawer::DrawerTab::Problems);
                    } else {
                        self.drawer.open_tab(drawer::DrawerTab::ZoneDiff);
                    }
                    self.toast(
                        if out.ok { ToastKind::Ok } else { ToastKind::Error },
                        out.toast,
                    );
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.build_zone.build_rx = None;
                    self.toast(ToastKind::Error, "Build worker ended unexpectedly.");
                }
            }
        }
        let Some(rx) = &self.build_zone.worker_rx else { return };
        let res = match rx.try_recv() {
            Ok(res) => res,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.build_zone.worker_rx = None;
                let msg = "Zone worker ended unexpectedly.".to_string();
                crate::log::log(&msg);
                self.build_zone.unlink_report = Some(msg.clone());
                self.toast(ToastKind::Error, msg);
                return;
            }
        };
        self.build_zone.worker_rx = None;
        match res {
            Ok(summary) => {
                crate::log::log(&summary);
                self.build_zone.unlink_report = Some(summary);
                self.toast(ToastKind::Ok, "Zone task completed");
            }
            Err(e) => {
                let msg = format!("Zone task failed: {e}");
                crate::log::log(&msg);
                self.build_zone.unlink_report = Some(msg.clone());
                self.toast(ToastKind::Error, msg);
            }
        }
    }

    pub(super) fn refresh_ported_materials(&mut self) {
        if let Some(ws) = &self.project.workspace {
            self.build_zone.ported_mats = porting::scan_ported_materials(ws);
            self.build_zone.ported_loaded_root = Some(ws.root.clone());
        } else {
            self.build_zone.ported_mats.clear();
            self.build_zone.ported_loaded_root = None;
        }
    }

    pub(super) fn build_zone_ui(&mut self, ui: &mut egui::Ui) {
        self.poll_build_zone();
        if self.project.workspace.as_ref().map(|w| &w.root) != self.build_zone.ported_loaded_root.as_ref() {
            self.refresh_ported_materials();
        }

        let mut op: Option<DeferredBuildOp> = None;

        let left = egui::Panel::left("build_zone_left")
            .resizable(true)
            .default_size(self.build_zone.left_width)
            .show(ui, |ui| fixed_panel_ui(ui, |ui| self.build_left_dock(ui, &mut op)));
        self.build_zone.left_width = left.response.rect.width().clamp(240.0, 440.0);

        let right = egui::Panel::right("build_zone_right")
            .resizable(true)
            .default_size(self.build_zone.right_width)
            .show(ui, |ui| fixed_panel_ui(ui, |ui| self.build_right_dock(ui, &mut op)));
        self.build_zone.right_width = right.response.rect.width().clamp(260.0, 480.0);

        egui::CentralPanel::default().show(ui, |ui| self.build_center_stage(ui, &mut op));

        if let Some(op) = op {
            self.apply_build_op(op);
        }
    }

    fn build_left_dock(&mut self, ui: &mut egui::Ui, op: &mut Option<DeferredBuildOp>) {
        let icons = self.theme.icons.clone();
        let recent = self.settings.recent_projects.clone();

        ui.horizontal_wrapped(|ui| {
            if ui.button(extras::icon_label_text(crate::theme::Icon::Add, "New…", &icons)).clicked() {
                self.project.new_open = !self.project.new_open;
                if self.project.new_open && self.project.new_base_game.is_none() {
                    self.project.new_base_game.clone_from(&self.root);
                }
            }
            if ui.button(extras::icon_label_text(crate::theme::Icon::FolderOpen, "Open…", &icons)).clicked() {
                *op = Some(DeferredBuildOp::OpenProjectDialog);
            }
            ui.menu_button("Recent", |ui| {
                if recent.is_empty() {
                    ui.weak("No recent projects");
                } else {
                    for p in &recent {
                        if ui.button(p).clicked() {
                            *op = Some(DeferredBuildOp::OpenProjectPath(PathBuf::from(p)));
                            ui.close();
                        }
                    }
                }
            });
        });
        ui.separator();

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let Some((targets, sources)) = self.project.workspace.as_ref().map(|ws| {
                (
                    ws.project
                        .targets
                        .iter()
                        .map(|t| (t.name.clone(), t.kind.code()))
                        .collect::<Vec<_>>(),
                    ws.project
                        .sources
                        .iter()
                        .map(|s| (s.enabled, s.id.clone(), s.game.clone(), s.path.clone()))
                        .collect::<Vec<_>>(),
                )
            }) else {
                ui.weak("No active project. Create or open a project, or use Unlinker & Zone Diff directly on any .ff fastfile.");
                return;
            };

            ui.label(egui::RichText::new("BUILD TARGETS").small().strong().color(ui.visuals().weak_text_color()));
            ui.add_space(4.0);
            if targets.is_empty() {
                ui.weak("No targets configured.");
            } else {
                for (idx, (tname, tkind)) in targets.iter().enumerate() {
                    let selected = self.build_zone.selected_target == idx;
                    ui.horizontal(|ui| {
                        if ui
                            .selectable_label(selected, format!("{tname} ({tkind})"))
                            .clicked()
                        {
                            self.build_zone.selected_target = idx;
                            self.build_zone.center_tab = BuildCenterTab::ManifestClosure;
                        }
                        if ui.small_button("Build").clicked() {
                            *op = Some(DeferredBuildOp::BuildOne(tname.clone()));
                        }
                        if ui.small_button("×").on_hover_text("Remove target").clicked() {
                            *op = Some(DeferredBuildOp::RemoveTarget(tname.clone()));
                        }
                    });
                }
            }
            ui.add_space(4.0);
            self.add_target_inline_ui(ui, op);

            ui.add_space(12.0);
            ui.separator();
            ui.add_space(8.0);
            ui.label(egui::RichText::new("PORTING SOURCES").small().strong().color(ui.visuals().weak_text_color()));
            ui.add_space(4.0);
            if sources.is_empty() {
                ui.weak("Mount owned CoD installs (MW2, BO2, CoD4, MW3…) as read-only porting sources.");
            } else {
                for (idx, (enabled, sid, sgame, spath)) in sources.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let mut en = *enabled;
                        if ui.checkbox(&mut en, "").changed() {
                            *op = Some(DeferredBuildOp::ToggleSource(idx, en));
                        }
                        ui.strong(sid);
                        ui.weak(format!("[{sgame}]"));
                        if spath.is_dir() && ui.small_button("Browse").on_hover_text("Open in Library").clicked() {
                            *op = Some(DeferredBuildOp::BrowseFolder(spath.clone()));
                        }
                        if ui.small_button("×").on_hover_text("Remove source").clicked() {
                            *op = Some(DeferredBuildOp::RemoveSource(sid.clone()));
                        }
                    });
                }
            }
            ui.add_space(4.0);
            self.add_source_inline_ui(ui, op);
        });
    }

    fn add_target_inline_ui(&mut self, ui: &mut egui::Ui, op: &mut Option<DeferredBuildOp>) {
        egui::CollapsingHeader::new("Add Build Target").default_open(false).show(ui, |ui| {
            ui.add(egui::TextEdit::singleline(&mut self.project.tgt_name).hint_text("name (e.g. mp_rust)"));
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("dock_tgt_kind")
                    .selected_text(self.project.tgt_kind.code())
                    .width(76.0)
                    .show_ui(ui, |ui| {
                        for k in [TargetKind::Mod, TargetKind::Map, TargetKind::AssetPack] {
                            ui.selectable_value(&mut self.project.tgt_kind, k, k.code());
                        }
                    });
                ui.checkbox(&mut self.project.tgt_pack_iwd, "Pack .iwd");
            });
            ui.add(egui::TextEdit::singleline(&mut self.project.tgt_base_zone).hint_text("base_zone (optional, e.g. mp_shipment.ff)"));
            ui.add(egui::TextEdit::singleline(&mut self.project.tgt_map).hint_text("maps/mp_rust.map (optional)"));
            if ui
                .add_enabled(!self.project.tgt_name.trim().is_empty(), egui::Button::new("Add Target"))
                .clicked()
            {
                *op = Some(DeferredBuildOp::AddTarget);
            }
        });
    }

    fn add_source_inline_ui(&mut self, ui: &mut egui::Ui, op: &mut Option<DeferredBuildOp>) {
        egui::CollapsingHeader::new("Mount Porting Source").default_open(false).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.project.src_id).hint_text("id (mw2)").desired_width(88.0));
                ui.add(egui::TextEdit::singleline(&mut self.project.src_game).hint_text("game (iw4)").desired_width(88.0));
            });
            ui.horizontal(|ui| {
                if ui.small_button("Folder…").clicked()
                    && let Some(dir) = rfd::FileDialog::new().set_title("Read-only source game folder").pick_folder()
                {
                    self.project.src_path = Some(dir);
                }
                match &self.project.src_path {
                    Some(p) => ui.monospace(p.display().to_string()),
                    None => ui.weak("No folder"),
                };
            });
            let ready = !self.project.src_id.trim().is_empty()
                && !self.project.src_game.trim().is_empty()
                && self.project.src_path.is_some();
            if ui.add_enabled(ready, egui::Button::new("Mount Source")).clicked() {
                *op = Some(DeferredBuildOp::AddSource);
            }
        });
    }

    fn build_center_stage(&mut self, ui: &mut egui::Ui, op: &mut Option<DeferredBuildOp>) {
        ui.horizontal(|ui| {
            for (tab, label) in BuildCenterTab::ALL {
                if ui.selectable_label(self.build_zone.center_tab == tab, label).clicked() {
                    self.build_zone.center_tab = tab;
                }
            }
        });
        ui.separator();

        if self.project.new_open {
            self.new_project_card_ui(ui, op);
            ui.add_space(8.0);
        }

        match self.build_zone.center_tab {
            BuildCenterTab::ManifestClosure => self.center_manifest_ui(ui, op),
            BuildCenterTab::TechsetRemap => self.center_techset_ui(ui, op),
            BuildCenterTab::UnlinkerDiff => self.center_unlinker_ui(ui, op),
        }
    }

    fn new_project_card_ui(&mut self, ui: &mut egui::Ui, op: &mut Option<DeferredBuildOp>) {
        egui::Frame::group(ui.style()).corner_radius(6).inner_margin(12).show(ui, |ui| {
            ui.label(egui::RichText::new("NEW SDK PROJECT WORKSPACE").small().strong().color(ui.visuals().weak_text_color()));
            ui.add_space(8.0);
            egui::Grid::new("dock_new_proj_grid").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
                ui.label("Project name");
                ui.add(egui::TextEdit::singleline(&mut self.project.new_name).hint_text("codol_rust_port").desired_width(260.0));
                ui.end_row();

                ui.label("Target game");
                egui::ComboBox::from_id_salt("dock_new_proj_target")
                    .width(260.0)
                    .selected_text(self.project.new_target.display_name())
                    .show_ui(ui, |ui| {
                        for t in TargetGame::ALL {
                            ui.selectable_value(&mut self.project.new_target, t, t.display_name());
                        }
                    });
                ui.end_row();

                ui.label("Workspace folder");
                ui.horizontal(|ui| {
                    if ui.button("Choose…").clicked()
                        && let Some(dir) = rfd::FileDialog::new().set_title("Workspace folder").pick_folder()
                    {
                        if self.project.new_name.trim().is_empty()
                            && let Some(n) = dir.file_name().map(|s| s.to_string_lossy().into_owned())
                        {
                            self.project.new_name = n;
                        }
                        self.project.new_dir = Some(dir);
                    }
                    match &self.project.new_dir {
                        Some(p) => ui.monospace(p.display().to_string()),
                        None => ui.weak("Required"),
                    };
                });
                ui.end_row();

                ui.label("Base game install");
                ui.horizontal(|ui| {
                    if ui.button("Choose…").clicked()
                        && let Some(dir) = rfd::FileDialog::new().set_title("Read-only base game folder").pick_folder()
                    {
                        self.project.new_base_game = Some(dir);
                    }
                    match &self.project.new_base_game {
                        Some(p) => ui.monospace(p.display().to_string()),
                        None => ui.weak("Optional (read-only)"),
                    };
                });
                ui.end_row();

                ui.label("Stage folder");
                ui.horizontal(|ui| {
                    if ui.button("Choose…").clicked()
                        && let Some(dir) = rfd::FileDialog::new().set_title("Staging / mod folder").pick_folder()
                    {
                        self.project.new_stage_dir = Some(dir);
                    }
                    match &self.project.new_stage_dir {
                        Some(p) => ui.monospace(p.display().to_string()),
                        None => ui.weak("Optional"),
                    };
                });
                ui.end_row();
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let ok = self.project.new_dir.is_some() && !self.project.new_name.trim().is_empty();
                if ui.add_enabled(ok, egui::Button::new("Create Project")).clicked() {
                    *op = Some(DeferredBuildOp::CreateProject);
                }
                if ui.button("Cancel").clicked() {
                    self.project.new_open = false;
                }
            });
        });
    }

    fn center_manifest_ui(&mut self, ui: &mut egui::Ui, op: &mut Option<DeferredBuildOp>) {
        let Some(ws) = &self.project.workspace else {
            if !self.project.new_open {
                ui.weak("Open or create a project to edit zone manifests and inspect ported asset closures.");
            }
            return;
        };
        let ported = self.ported_manifest_lines();
        ui.horizontal(|ui| {
            ui.strong(format!("Ported closure: {} entries", ported.len()));
            ui.weak(format!("· Target engine: {}", ws.project.target.display_name()));
        });
        ui.add_space(4.0);

        let Some(tgt) = ws.project.targets.get(self.build_zone.selected_target) else {
            ui.weak("Add a build target in the left panel to edit its zone_source manifest.");
            return;
        };
        let manifest_path = ws.root.join(&tgt.manifest);
        if self.build_zone.manifest_loaded_for.as_ref() != Some(&manifest_path) {
            self.build_zone.manifest_buf = std::fs::read_to_string(&manifest_path).unwrap_or_else(|_| {
                format!(
                    "// Atlas zone manifest for {}\n>game,{}\n",
                    tgt.name,
                    ws.project.target.code()
                )
            });
            self.build_zone.manifest_loaded_for = Some(manifest_path.clone());
            self.build_zone.manifest_dirty = false;
        }

        let parsed = ZoneManifest::parse(&self.build_zone.manifest_buf);
        ui.horizontal(|ui| {
            ui.monospace(tgt.manifest.display().to_string());
            match &parsed {
                Ok(m) => {
                    ui.colored_label(
                        extras::col(self.theme.colors.success),
                        format!("[OK] {} assets, {} ignores", m.assets.len(), m.ignores.len()),
                    );
                }
                Err(e) => {
                    ui.colored_label(extras::col(self.theme.colors.error), format!("[ERR] {e}"));
                }
            }
            if ui
                .add_enabled(self.build_zone.manifest_dirty, egui::Button::new("Save Manifest"))
                .clicked()
            {
                *op = Some(DeferredBuildOp::SaveManifest(
                    manifest_path,
                    self.build_zone.manifest_buf.clone(),
                ));
            }
        });
        ui.add_space(4.0);

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let resp = ui.add(
                egui::TextEdit::multiline(&mut self.build_zone.manifest_buf)
                    .code_editor()
                    .desired_width(f32::INFINITY)
                    .desired_rows(18),
            );
            if resp.changed() {
                self.build_zone.manifest_dirty = true;
            }
        });
    }

    fn center_techset_ui(&mut self, ui: &mut egui::Ui, op: &mut Option<DeferredBuildOp>) {
        let Some(_ws) = &self.project.workspace else {
            ui.weak("Open a project workspace to inspect and remap ported materials for CoDOL 3.19.");
            return;
        };
        ui.horizontal(|ui| {
            if ui.button("Refresh Ported Materials").clicked() {
                self.refresh_ported_materials();
            }
            let remap_needed = self
                .build_zone
                .ported_mats
                .iter()
                .filter(|m| m.current_techset != m.suggested_codol_techset)
                .count();
            if ui
                .add_enabled(
                    remap_needed > 0,
                    egui::Button::new(format!("Auto-Remap All ({remap_needed}) -> CoDOL 3.19")),
                )
                .clicked()
            {
                *op = Some(DeferredBuildOp::AutoRemapAllCodol);
            }
        });
        ui.add_space(6.0);

        if self.build_zone.ported_mats.is_empty() {
            ui.weak("No materials in ported/materials/*.json yet. Port materials or models from Library to remap their techsets.");
            return;
        }

        let colors = self.theme.colors.clone();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            egui::Grid::new("techset_remap_grid")
                .striped(true)
                .num_columns(5)
                .spacing([12.0, 4.0])
                .show(ui, |ui| {
                    ui.strong("Material");
                    ui.strong("Current Techset");
                    ui.strong("CoDOL 3.19 Target");
                    ui.strong("Maps");
                    ui.strong("Action");
                    ui.end_row();

                    for entry in &self.build_zone.ported_mats {
                        ui.monospace(&entry.name);
                        let cur = if entry.current_techset.is_empty() { "(none)" } else { &entry.current_techset };
                        ui.monospace(cur);
                        let matched = entry.current_techset == entry.suggested_codol_techset;
                        ui.colored_label(
                            extras::col(if matched { colors.success } else { colors.warning }),
                            egui::RichText::new(&entry.suggested_codol_techset).monospace(),
                        );
                        ui.monospace(format!(
                            "{}{}{}",
                            entry.texture_count,
                            if entry.has_normal { " +N" } else { "" },
                            if entry.has_spec { " +S" } else { "" }
                        ));
                        if matched {
                            ui.weak("[OK]");
                        } else if ui.small_button("Apply").clicked() {
                            *op = Some(DeferredBuildOp::ApplySingleTechset(
                                entry.path.clone(),
                                entry.suggested_codol_techset.clone(),
                            ));
                        }
                        ui.end_row();
                    }
                });
        });
    }

    fn center_unlinker_ui(&mut self, ui: &mut egui::Ui, op: &mut Option<DeferredBuildOp>) {
        let busy = self.build_zone.worker_rx.is_some();
        egui::Grid::new("unlinker_controls_grid").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
            ui.label("Primary fastfile (.ff)");
            ui.horizontal(|ui| {
                if ui.button("Choose .ff…").clicked()
                    && let Some(p) = rfd::FileDialog::new().add_filter("Fastfile", &["ff"]).pick_file()
                {
                    self.build_zone.ff_primary = Some(p);
                }
                match &self.build_zone.ff_primary {
                    Some(p) => ui.monospace(p.display().to_string()),
                    None => ui.weak("Pick a CoDOL, IW, or BO2 .ff fastfile"),
                };
            });
            ui.end_row();

            ui.label("Compare against (.ff)");
            ui.horizontal(|ui| {
                if ui.button("Optional stock .ff…").clicked()
                    && let Some(p) = rfd::FileDialog::new().add_filter("Fastfile", &["ff"]).pick_file()
                {
                    self.build_zone.ff_compare = Some(p);
                }
                if self.build_zone.ff_compare.is_some() && ui.small_button("Clear").clicked() {
                    self.build_zone.ff_compare = None;
                }
                match &self.build_zone.ff_compare {
                    Some(p) => ui.monospace(p.display().to_string()),
                    None => ui.weak("Optional (computes stock-vs-built ZoneDiff)"),
                };
            });
            ui.end_row();

            ui.label("Unlink / Rebuild folder");
            ui.horizontal(|ui| {
                if ui.button("Choose folder…").clicked()
                    && let Some(dir) = rfd::FileDialog::new().set_title("Unlinked zone folder").pick_folder()
                {
                    self.build_zone.unlink_dir = Some(dir);
                }
                match &self.build_zone.unlink_dir {
                    Some(p) => ui.monospace(p.display().to_string()),
                    None => ui.weak("Destination for Unlink or source folder containing zone.tsv for Rebuild"),
                };
            });
            ui.end_row();
        });

        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            let has_ff = self.build_zone.ff_primary.is_some();
            let has_dir = self.build_zone.unlink_dir.is_some();
            if busy {
                ui.spinner();
                ui.label("Running fastfile task…");
            }
            if ui
                .add_enabled(!busy && has_ff, egui::Button::new("Inspect / Diff Fastfile"))
                .clicked()
            {
                *op = Some(DeferredBuildOp::InspectOrDiffFastfile);
            }
            if ui
                .add_enabled(!busy && has_ff && has_dir, egui::Button::new("Unlink Zone to Folder"))
                .on_hover_text("Dump every asset + plain-text MapEnts/RawFiles (CoDOL & BO2)")
                .clicked()
            {
                *op = Some(DeferredBuildOp::UnlinkFastfile);
            }
            if ui
                .add_enabled(!busy && has_dir, egui::Button::new("Rebuild Zone from Folder…"))
                .on_hover_text("Link an unlinked CoDOL zone.tsv folder back into a sealed .ff")
                .clicked()
            {
                *op = Some(DeferredBuildOp::RebuildUnlinkedZone);
            }
        });
        ui.separator();

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if let Some(rep) = &self.build_zone.unlink_report {
                ui.monospace(rep);
            } else {
                ui.weak("Select a fastfile above to inspect its asset table, diff two zones, unlink to disk, or rebuild a modified zone folder.");
            }
        });
    }

    fn build_right_dock(&self, ui: &mut egui::Ui, op: &mut Option<DeferredBuildOp>) {
        let colors = self.theme.colors.clone();
        let Some(ws) = &self.project.workspace else {
            ui.label(egui::RichText::new("INSPECTOR").small().strong().color(ui.visuals().weak_text_color()));
            ui.add_space(8.0);
            ui.weak("No project workspace loaded.");
            return;
        };

        ui.horizontal(|ui| {
            ui.strong(&ws.project.name);
            ui.label(egui::RichText::new(ws.project.target.display_name()).color(ui.visuals().hyperlink_color));
        });
        ui.monospace(ws.root.display().to_string());
        ui.add_space(6.0);

        let busy = self.build_zone.build_rx.is_some();
        let has_targets = !ws.project.targets.is_empty();
        let has_mod = ws.project.targets.iter().any(|t| t.kind == TargetKind::Mod);
        let has_map = ws.project.targets.iter().any(|t| t.kind == TargetKind::Map);
        let has_stage = ws.project.stage_dir.is_some();

        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!busy && has_mod, egui::Button::new("Build mod.ff"))
                .on_hover_text("Compile standalone CoDOL 3.19 mod.ff on a background thread")
                .clicked()
            {
                *op = Some(DeferredBuildOp::BuildModFf);
            }
            if ui
                .add_enabled(!busy && has_map, egui::Button::new("Build Usermap"))
                .on_hover_text("Compile custom r1xo usermap triplet (mp_<map>.ff, _load.ff, _const.ff)")
                .clicked()
            {
                *op = Some(DeferredBuildOp::BuildUsermap);
            }
            if ui
                .add_enabled(!busy && has_targets, egui::Button::new("Dry-Run"))
                .on_hover_text("Validate & compile without writing output files")
                .clicked()
            {
                *op = Some(DeferredBuildOp::DryRunAll);
            }
            if ui
                .add_enabled(!busy && has_targets, egui::Button::new("Check Closure"))
                .on_hover_text("Resolve transitive asset dependencies & report missing assets in Problems")
                .clicked()
            {
                *op = Some(DeferredBuildOp::CheckClosure);
            }
            if ui
                .add_enabled(!busy && has_targets && has_stage, egui::Button::new("Stage for r1xo"))
                .on_hover_text("Build all targets and copy outputs into stage_dir for r1xo")
                .clicked()
            {
                *op = Some(DeferredBuildOp::StageForR1xo);
            }
        });
        ui.horizontal_wrapped(|ui| {
            if ui.small_button("Check").clicked() {
                *op = Some(DeferredBuildOp::Validate);
            }
            if ui.add_enabled(!busy && has_targets, egui::Button::new("Build All").small()).clicked() {
                *op = Some(DeferredBuildOp::BuildAll);
            }
            if ui.small_button("Reveal").clicked() {
                workflow::reveal(&ws.root);
            }
            if ui.small_button("Close").clicked() {
                *op = Some(DeferredBuildOp::CloseProject);
            }
            if busy {
                ui.spinner();
            }
        });
        ui.separator();

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.label(egui::RichText::new("PATHS & STAGING").small().strong().color(ui.visuals().weak_text_color()));
            ui.add_space(4.0);
            egui::Grid::new("dock_proj_paths").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
                ui.weak("Base game");
                ui.horizontal(|ui| {
                    if ui.small_button("Pick…").clicked() {
                        *op = Some(DeferredBuildOp::PickBaseGame);
                    }
                    if let Some(p) = &ws.project.base_game
                        && p.is_dir()
                        && ui.small_button("Browse").clicked()
                    {
                        *op = Some(DeferredBuildOp::BrowseFolder(p.clone()));
                    }
                });
                ui.end_row();
                if let Some(p) = &ws.project.base_game {
                    ui.weak("");
                    ui.monospace(p.display().to_string());
                    ui.end_row();
                }

                ui.weak("Stage dir");
                ui.horizontal(|ui| {
                    if ui.small_button("Pick…").clicked() {
                        *op = Some(DeferredBuildOp::PickStageDir);
                    }
                    if ws.project.stage_dir.is_some() && ui.small_button("Clear").clicked() {
                        *op = Some(DeferredBuildOp::ClearStageDir);
                    }
                });
                ui.end_row();
                if let Some(p) = &ws.project.stage_dir {
                    ui.weak("");
                    ui.monospace(p.display().to_string());
                    ui.end_row();
                }
            });

            ui.add_space(12.0);
            if let Some(report) = &self.project.report {
                let errs = report.errors();
                let warns = report.warnings();
                let header = format!("Validation: {errs} error(s), {warns} warning(s)");
                egui::CollapsingHeader::new(header)
                    .default_open(errs > 0 || warns > 0)
                    .show(ui, |ui| {
                        for c in &report.checks {
                            let col = match c.severity {
                                Severity::Ok => extras::col(colors.success),
                                Severity::Warn => extras::col(colors.warning),
                                Severity::Error => extras::col(colors.error),
                            };
                            ui.horizontal_wrapped(|ui| {
                                ui.colored_label(col, format!("[{}]", c.severity.tag()));
                                ui.strong(&c.area);
                                ui.label(&c.message);
                            });
                        }
                    });
            }

            if let Some(last) = &self.project.last_build {
                ui.add_space(8.0);
                egui::CollapsingHeader::new("Latest Build Output").default_open(true).show(ui, |ui| {
                    ui.monospace(last);
                });
            }
        });
    }

    fn apply_build_op(&mut self, op: DeferredBuildOp) {
        match op {
            DeferredBuildOp::OpenProjectDialog => {
                if let Some(dir) = rfd::FileDialog::new().set_title("Open Atlas project folder").pick_folder() {
                    self.open_project(&dir);
                }
            }
            DeferredBuildOp::OpenProjectPath(p) => self.open_project(&p),
            DeferredBuildOp::CreateProject => {
                let Some(dir) = self.project.new_dir.clone() else { return };
                let name = self.project.new_name.trim().to_string();
                match Workspace::init(
                    &dir,
                    &name,
                    self.project.new_target,
                    self.project.new_base_game.clone(),
                    self.project.new_stage_dir.clone(),
                ) {
                    Ok(ws) => {
                        self.project.new_open = false;
                        self.project.new_name.clear();
                        self.project.new_dir = None;
                        self.open_project(&ws.root);
                    }
                    Err(e) => self.toast(ToastKind::Error, format!("Create project failed: {e:#}")),
                }
            }
            DeferredBuildOp::CloseProject => self.close_project(),
            DeferredBuildOp::Validate => self.validate_active_project(),
            DeferredBuildOp::CheckClosure => self.spawn_check_closure(),
            DeferredBuildOp::DryRunAll => self.spawn_project_build(None, BuildOptions { stage: false, dry_run: true }),
            DeferredBuildOp::BuildModFf => {
                let target = self
                    .project
                    .workspace
                    .as_ref()
                    .and_then(|ws| {
                        ws.project
                            .targets
                            .get(self.build_zone.selected_target)
                            .filter(|t| t.kind == TargetKind::Mod)
                            .or_else(|| ws.project.targets.iter().find(|t| t.kind == TargetKind::Mod))
                            .map(|t| t.name.clone())
                    });
                self.spawn_project_build(target, BuildOptions { stage: false, dry_run: false });
            }
            DeferredBuildOp::BuildUsermap => {
                let target = self
                    .project
                    .workspace
                    .as_ref()
                    .and_then(|ws| {
                        ws.project
                            .targets
                            .get(self.build_zone.selected_target)
                            .filter(|t| t.kind == TargetKind::Map)
                            .or_else(|| ws.project.targets.iter().find(|t| t.kind == TargetKind::Map))
                            .map(|t| t.name.clone())
                    });
                self.spawn_project_build(target, BuildOptions { stage: false, dry_run: false });
            }
            DeferredBuildOp::StageForR1xo => self.spawn_project_build(None, BuildOptions { stage: true, dry_run: false }),
            DeferredBuildOp::BuildAll => self.spawn_project_build(None, BuildOptions { stage: false, dry_run: false }),
            DeferredBuildOp::BuildOne(name) => self.spawn_project_build(Some(name), BuildOptions { stage: false, dry_run: false }),
            DeferredBuildOp::RemoveTarget(name) => {
                if let Some(ws) = self.project.workspace.as_mut()
                    && ws.remove_target(&name)
                {
                    self.build_zone.selected_target = 0;
                    self.save_project_state();
                }
            }
            DeferredBuildOp::AddTarget => self.add_project_target_from_form(),
            DeferredBuildOp::ToggleSource(idx, en) => {
                if let Some(ws) = self.project.workspace.as_mut()
                    && let Some(src) = ws.project.sources.get_mut(idx)
                {
                    src.enabled = en;
                    self.save_project_state();
                }
            }
            DeferredBuildOp::RemoveSource(id) => {
                if let Some(ws) = self.project.workspace.as_mut()
                    && ws.remove_source(&id)
                {
                    self.save_project_state();
                }
            }
            DeferredBuildOp::AddSource => self.add_project_source_from_form(),
            DeferredBuildOp::BrowseFolder(path) => {
                self.open_root(path);
                self.workspace = SdkWorkspace::Library;
            }
            DeferredBuildOp::PickBaseGame => {
                if let Some(dir) = rfd::FileDialog::new().set_title("Base game folder (read-only)").pick_folder()
                    && let Some(ws) = self.project.workspace.as_mut()
                {
                    ws.project.base_game = Some(dir);
                    self.save_project_state();
                }
            }
            DeferredBuildOp::PickStageDir => {
                if let Some(dir) = rfd::FileDialog::new().set_title("Staging / drop-in folder").pick_folder()
                    && let Some(ws) = self.project.workspace.as_mut()
                {
                    ws.project.stage_dir = Some(dir);
                    self.save_project_state();
                }
            }
            DeferredBuildOp::ClearStageDir => {
                if let Some(ws) = self.project.workspace.as_mut() {
                    ws.project.stage_dir = None;
                    self.save_project_state();
                }
            }
            DeferredBuildOp::SaveManifest(path, text) => {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                match std::fs::write(&path, text) {
                    Ok(()) => {
                        self.build_zone.manifest_dirty = false;
                        self.validate_active_project();
                        self.toast(ToastKind::Ok, format!("Saved {}", path.display()));
                    }
                    Err(e) => self.toast(ToastKind::Error, format!("Save failed: {e}")),
                }
            }
            DeferredBuildOp::ApplySingleTechset(path, ts) => {
                match porting::write_ported_material_techset(&path, &ts) {
                    Ok(()) => {
                        self.refresh_ported_materials();
                        self.toast(ToastKind::Ok, format!("Remapped techset -> {ts}"));
                    }
                    Err(e) => self.toast(ToastKind::Error, format!("{e:#}")),
                }
            }
            DeferredBuildOp::AutoRemapAllCodol => {
                let mut count = 0usize;
                let items = self.build_zone.ported_mats.clone();
                for item in items {
                    if item.current_techset != item.suggested_codol_techset
                        && porting::write_ported_material_techset(&item.path, &item.suggested_codol_techset).is_ok()
                    {
                        count += 1;
                    }
                }
                self.refresh_ported_materials();
                self.toast(ToastKind::Ok, format!("Remapped {count} material(s) to CoDOL 3.19 techsets"));
            }
            DeferredBuildOp::InspectOrDiffFastfile => self.spawn_inspect_fastfile(),
            DeferredBuildOp::UnlinkFastfile => self.spawn_unlink_fastfile(),
            DeferredBuildOp::RebuildUnlinkedZone => self.spawn_rebuild_unlinked(),
        }
    }

    fn save_project_state(&mut self) {
        let Some(ws) = self.project.workspace.as_ref() else { return };
        if let Err(e) = ws.save() {
            self.toast(ToastKind::Error, format!("Could not save {PROJECT_FILE}: {e:#}"));
            return;
        }
        self.project.report = Some(ws.validate());
    }

    fn add_project_target_from_form(&mut self) {
        let name = self.project.tgt_name.trim().to_string();
        let kind = self.project.tgt_kind;
        let map = Some(self.project.tgt_map.trim()).filter(|s| !s.is_empty()).map(PathBuf::from);
        let base_zone = Some(self.project.tgt_base_zone.trim()).filter(|s| !s.is_empty()).map(str::to_string);
        let pack_iwd = self.project.tgt_pack_iwd;
        if let Some(ws) = self.project.workspace.as_mut() {
            let manifest = ws.project.paths.zone_source.join(format!("{name}.zone"));
            match ws.add_target(BuildTarget { name, kind, manifest, map, base_zone, pack_iwd }) {
                Ok(()) => {
                    self.project.tgt_name.clear();
                    self.project.tgt_map.clear();
                    self.project.tgt_base_zone.clear();
                    self.project.tgt_pack_iwd = false;
                    self.save_project_state();
                }
                Err(e) => self.toast(ToastKind::Error, format!("{e:#}")),
            }
        }
    }

    fn add_project_source_from_form(&mut self) {
        let id = self.project.src_id.trim().to_string();
        let game = self.project.src_game.trim().to_string();
        let Some(path) = self.project.src_path.clone() else { return };
        if let Some(ws) = self.project.workspace.as_mut() {
            match ws.add_source(SourceInstall { id, game, path, enabled: true }) {
                Ok(()) => {
                    self.project.src_id.clear();
                    self.project.src_game.clear();
                    self.project.src_path = None;
                    self.save_project_state();
                }
                Err(e) => self.toast(ToastKind::Error, format!("{e:#}")),
            }
        }
    }

    fn spawn_check_closure(&mut self) {
        let Some(ws) = self.project.workspace.clone() else { return };
        let target = ws
            .project
            .targets
            .get(self.build_zone.selected_target)
            .or_else(|| ws.project.targets.first())
            .map(|t| t.name.clone());
        let (tx, rx) = channel();
        self.build_zone.build_rx = Some(rx);
        let job = self.jobs.start("Checking asset closure");
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _job = job;
            let outcome = match crate::zone::linker::check_closure(&ws, target.as_deref()) {
                Ok(rep) => {
                    let errs = rep.validation.errors();
                    let warns = rep.validation.warnings();
                    let ok = errs == 0;
                    ProjectBuildOutcome {
                        ok,
                        summary: rep.summary(),
                        toast: format!("Closure: {} resolved, {errs} err, {warns} warn", rep.resolved.len()),
                        issues: rep.validation.issues,
                        open_problems: errs > 0 || warns > 0,
                    }
                }
                Err(e) => ProjectBuildOutcome {
                    ok: false,
                    summary: format!("Closure check failed: {e:#}"),
                    toast: format!("Closure check failed: {e:#}"),
                    issues: Vec::new(),
                    open_problems: true,
                },
            };
            let _ = tx.send(outcome);
            ctx.request_repaint();
        });
    }

    fn spawn_project_build(&mut self, single: Option<String>, opts: BuildOptions) {
        let Some(ws) = self.project.workspace.clone() else { return };
        let label = if opts.dry_run {
            "Dry-run zone build"
        } else if opts.stage {
            "Building & staging for r1xo"
        } else {
            "Compiling zone"
        };
        let (tx, rx) = channel();
        self.build_zone.build_rx = Some(rx);
        let job = self.jobs.start(label);
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _job = job;
            let res = match single.as_deref() {
                Some(name) => crate::zone::linker::build_target(&ws, Some(name), opts).map(|r| vec![r]),
                None => crate::zone::linker::build_all(&ws, opts),
            };
            let outcome = match res {
                Ok(rs) => {
                    let mut issues = Vec::new();
                    for r in &rs {
                        if let Some(pre) = &r.pre_validation {
                            issues.extend(pre.issues.clone());
                        }
                        if let Some(post) = &r.post_validation {
                            issues.extend(post.issues.clone());
                        }
                    }
                    let summary = rs
                        .iter()
                        .map(crate::zone::linker::BuildReport::summary)
                        .collect::<Vec<_>>()
                        .join("\n");
                    let toast = if opts.dry_run {
                        "Dry-run check passed".to_string()
                    } else if opts.stage {
                        format!("Built & staged {} target(s) for r1xo", rs.len())
                    } else {
                        format!("Built {} target(s)", rs.len())
                    };
                    ProjectBuildOutcome {
                        ok: true,
                        summary,
                        toast,
                        issues,
                        open_problems: false,
                    }
                }
                Err(e) => ProjectBuildOutcome {
                    ok: false,
                    summary: format!("Build failed: {e:#}"),
                    toast: format!("Build failed: {e:#}"),
                    issues: vec![crate::zone::backend::ValidationIssue {
                        severity: crate::zone::backend::IssueSeverity::Error,
                        area: single.unwrap_or_else(|| "build".into()),
                        message: format!("{e:#}"),
                    }],
                    open_problems: true,
                },
            };
            let _ = tx.send(outcome);
            ctx.request_repaint();
        });
    }

    fn resolve_key_root(&self, ff: &Path) -> Option<PathBuf> {
        self.project
            .workspace
            .as_ref()
            .and_then(|ws| ws.project.base_game.clone())
            .or_else(|| self.root.clone())
            .or_else(|| infer_game_root(ff))
            .or_else(|| ff.parent().map(Path::to_path_buf))
    }

    fn spawn_inspect_fastfile(&mut self) {
        let Some(primary) = self.build_zone.ff_primary.clone() else { return };
        let compare = self.build_zone.ff_compare.clone();
        let key_root = self.resolve_key_root(&primary);
        let (tx, rx) = channel();
        self.build_zone.worker_rx = Some(rx);
        let job = self.jobs.start("Inspecting fastfile");
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _job = job;
            let res = inspect_fastfile_worker(&primary, compare.as_deref(), key_root.as_deref())
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(res);
            ctx.request_repaint();
        });
    }

    fn spawn_unlink_fastfile(&mut self) {
        let (Some(primary), Some(out_dir)) = (self.build_zone.ff_primary.clone(), self.build_zone.unlink_dir.clone()) else {
            return;
        };
        let key_root = self.resolve_key_root(&primary);
        let (tx, rx) = channel();
        self.build_zone.worker_rx = Some(rx);
        let job = self.jobs.start("Unlinking fastfile");
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _job = job;
            let res = unlink_fastfile_worker(&primary, &out_dir, key_root.as_deref())
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(res);
            ctx.request_repaint();
        });
    }

    fn spawn_rebuild_unlinked(&mut self) {
        let Some(src_dir) = self.build_zone.unlink_dir.clone() else { return };
        let Some(out_ff) = rfd::FileDialog::new()
            .set_title("Save rebuilt fastfile (.ff)")
            .set_file_name("rebuilt.ff")
            .add_filter("Fastfile", &["ff"])
            .save_file()
        else {
            return;
        };
        let key_root = self
            .build_zone
            .ff_primary
            .as_deref()
            .and_then(|p| self.resolve_key_root(p))
            .or_else(|| self.resolve_key_root(&src_dir));
        let (tx, rx) = channel();
        self.build_zone.worker_rx = Some(rx);
        let job = self.jobs.start("Rebuilding fastfile");
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _job = job;
            let res = rebuild_unlinked_worker(&src_dir, &out_ff, key_root.as_deref())
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(res);
            ctx.request_repaint();
        });
    }
}

fn rebuild_unlinked_worker(
    src_dir: &Path,
    out_ff: &Path,
    key_root: Option<&Path>,
) -> anyhow::Result<String> {
    use anyhow::Context as _;
    let orig_root = std::fs::read_to_string(src_dir.join("original.txt"))
        .ok()
        .and_then(|t| infer_game_root(Path::new(t.trim())));
    let root = key_root
        .map(Path::to_path_buf)
        .or(orig_root)
        .context("open a CoDOL game folder or set Base game in project paths to supply the archive key")?;
    let key = crate::zone::export::find_key(&root)?;
    let r = crate::zonefiles::build(src_dir, &key, out_ff, false)?;
    Ok(format!(
        "Rebuilt {} ({} bytes): {} asset(s) replaced, {} removed, {} pointer(s) relocated.",
        out_ff.display(),
        r.bytes,
        r.replaced.len(),
        r.removed.len(),
        r.relocated
    ))
}

fn is_t6_fastfile_bytes(bytes: &[u8]) -> bool {
    bytes
        .get(0..8)
        .is_some_and(|m| matches!(m, b"TAff0100" | b"ABff0100" | b"TAffu100"))
}

fn inspect_fastfile_worker(
    primary: &Path,
    compare: Option<&Path>,
    key_root: Option<&Path>,
) -> anyhow::Result<String> {
    use anyhow::Context as _;
    if let Ok(raw) = std::fs::read(primary)
        && is_t6_fastfile_bytes(&raw)
    {
        let stem = primary.file_stem().and_then(|s| s.to_str());
        let z = crate::zone::t6::open_named(&raw, stem)?;
        let list = z.asset_list()?;
        return Ok(format!(
            "T6 Fastfile: {}\nName:     {} ({})\nImage:    {} bytes\nAssets:   {}\nStrings:  {}\nDepends:  {}",
            primary.display(),
            z.name,
            if z.signed { "signed" } else { "unsigned" },
            z.image.len(),
            list.assets.len(),
            list.strings.len(),
            list.depends.join(", ")
        ));
    }
    let root = key_root.context("open a CoDOL/IW game folder or set Base game in project paths to supply the archive key")?;
    let key = crate::zone::export::find_key(root)?;
    let z1 = crate::zone::Zone::open(primary, &key)?;
    let backend = crate::zone::backend::CodolBackend::new(TargetGame::Codol319);
    let val = backend.validate_zone(&z1);
    let mut out = format!(
        "Fastfile: {}\nVersion:  {}\nImage:    {} bytes\nAssets:   {}\nStrings:  {}\nValidate: {} error(s), {} warning(s)\n",
        primary.display(),
        z1.version,
        z1.data.len(),
        z1.assets.len(),
        z1.string_count,
        val.errors(),
        val.warnings()
    );
    if let Some(cmp_path) = compare {
        let z2 = crate::zone::Zone::open(cmp_path, &key)?;
        let diff = backend.diff_zones(&z2, &z1);
        let _ = write!(
            out,
            "\nZoneDiff vs {}:\n  Byte delta:  {:+} B ({} -> {})\n  Asset delta: {:+} ({} -> {})\n",
            cmp_path.display(),
            diff.byte_delta(),
            diff.stock_bytes,
            diff.built_bytes,
            diff.asset_delta(),
            diff.stock_assets,
            diff.built_assets
        );
        for (ty, s, b) in diff.changed_types() {
            let _ = writeln!(out, "  type {ty:2}: {s} -> {b}");
        }
    }
    Ok(out)
}

fn unlink_fastfile_worker(
    primary: &Path,
    out_dir: &Path,
    key_root: Option<&Path>,
) -> anyhow::Result<String> {
    use anyhow::Context as _;
    let is_t6 = std::fs::read(primary).is_ok_and(|b| is_t6_fastfile_bytes(&b));
    if is_t6 {
        let (assets, files) = crate::zone::t6_files::unpack(primary, out_dir)?;
        return Ok(format!(
            "Unlinked Black Ops II zone {} -> {}\n  Assets scanned: {assets}\n  Files written:  {files}",
            primary.display(),
            out_dir.display()
        ));
    }
    let root = key_root.context("open a CoDOL game folder or set Base game in project paths to supply the archive key")?;
    let key = crate::zone::export::find_key(root)?;
    let count = crate::zonefiles::unpack(primary, &key, out_dir)?;
    Ok(format!(
        "Unlinked CoDOL zone {} -> {}\n  Assets written: {count} (zone.tsv + assets/ + plain-text MapEnts/RawFiles)",
        primary.display(),
        out_dir.display()
    ))
}
