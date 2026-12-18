//! GUI window for managing an Atlas SDK project workspace (`atlas-project.ini`).

use super::*;
use crate::project::{BuildTarget, PROJECT_FILE, Severity, SourceInstall, TargetGame, TargetKind, ValidationReport, Workspace};
use std::path::Path;

#[derive(Default)]
pub(super) struct ProjectState {
    pub(super) workspace: Option<Workspace>,
    report: Option<ValidationReport>,
    last_build: Option<String>,
    // "New project" inline form
    new_open: bool,
    new_name: String,
    new_target: TargetGame,
    new_dir: Option<PathBuf>,
    new_base_game: Option<PathBuf>,
    new_stage_dir: Option<PathBuf>,
    // "Add source" inline form
    src_id: String,
    src_game: String,
    src_path: Option<PathBuf>,
    // "Add target" inline form
    tgt_name: String,
    tgt_kind: TargetKind,
    tgt_map: String,
    tgt_base_zone: String,
    tgt_pack_iwd: bool,
}

impl ProjectState {
    pub(super) fn label(&self) -> Option<&str> {
        self.workspace.as_ref().map(|ws| ws.project.name.as_str())
    }

    pub(super) fn open_new_form(&mut self, default_base: Option<PathBuf>) {
        self.new_open = true;
        if self.new_base_game.is_none() {
            self.new_base_game = default_base;
        }
    }
}

enum ProjectAction {
    OpenDialog,
    OpenPath(PathBuf),
    CreateProject,
    Close,
    Validate,
    Reveal(PathBuf),
    PickBaseGame,
    OpenInBrowser(PathBuf),
    PickStageDir,
    ClearStageDir,
    ToggleSource(usize, bool),
    RemoveSource(String),
    AddSource,
    RemoveTarget(String),
    BuildTarget(String),
    BuildAll,
    AddTarget,
}

impl App {
    pub(super) fn open_project(&mut self, path: &Path) {
        let ws = match Workspace::open(path) {
            Ok(ws) => ws,
            Err(e) => {
                self.toast(ToastKind::Error, format!("Could not open project: {e:#}"));
                return;
            }
        };
        let report = ws.validate();
        let name = ws.project.name.clone();
        let root = ws.root.clone();
        let base_game = ws.project.base_game.clone();
        self.settings.add_recent_project(&root);
        self.save_settings();
        self.project.workspace = Some(ws);
        self.project.report = Some(report.clone());
        self.project.new_open = false;

        if let Some(bg) = base_game
            && bg.is_dir()
            && self.root.as_deref() != Some(bg.as_path())
        {
            self.open_root(bg);
        }

        let summary = format!(
            "Opened project '{name}' ({} error(s), {} warning(s))",
            report.errors(),
            report.warnings()
        );
        crate::log::log(&summary);
        self.toast(
            if report.is_ok() { ToastKind::Ok } else { ToastKind::Warn },
            summary,
        );
    }

    pub(super) fn close_project(&mut self) {
        if let Some(ws) = self.project.workspace.take() {
            self.toast(ToastKind::Ok, format!("Closed project '{}'", ws.project.name));
        }
        self.project.report = None;
        self.project.last_build = None;
    }

    pub(super) fn validate_active_project(&mut self) {
        if let Some(ws) = &self.project.workspace {
            let report = ws.validate();
            self.toast(
                if report.is_ok() { ToastKind::Ok } else { ToastKind::Warn },
                format!("Project check: {} error(s), {} warning(s)", report.errors(), report.warnings()),
            );
            self.project.report = Some(report);
        }
    }

    pub(super) fn build_all_project_targets(&mut self) {
        if let Some(ws) = &self.project.workspace {
            let opts = crate::zone::linker::BuildOptions {
                stage: ws.project.stage_dir.is_some(),
                dry_run: false,
            };
            match crate::zone::linker::build_all(ws, opts) {
                Ok(rs) => {
                    let count = rs.len();
                    let summary = format_build_summary(&rs);
                    self.project.last_build = Some(summary.clone());
                    self.toast(ToastKind::Ok, format!("Built {count} target(s)"));
                    crate::log::log(summary);
                }
                Err(e) => {
                    let msg = format!("Build failed: {e:#}");
                    self.project.last_build = Some(msg.clone());
                    self.toast(ToastKind::Error, msg);
                }
            }
        }
    }

    fn save_and_validate_project(&mut self) {
        let Some(ws) = self.project.workspace.as_ref() else { return };
        if let Err(e) = ws.save() {
            self.toast(ToastKind::Error, format!("Could not save {}: {e:#}", PROJECT_FILE));
            return;
        }
        self.project.report = Some(ws.validate());
    }

    pub(super) fn project_window(&mut self, ctx: &egui::Context) {
        if !self.project_open {
            return;
        }
        let mut open = self.project_open;
        let mut action: Option<ProjectAction> = None;
        let colors = self.theme.colors.clone();
        let icons = self.theme.icons.clone();
        let recent_projects = self.settings.recent_projects.clone();

        let vp_id = egui::ViewportId::from_hash_of("project_workspace");
        let vp_builder = egui::ViewportBuilder::default()
            .with_title("Project Workspace — Atlas")
            .with_inner_size([600.0, 480.0])
            .with_min_inner_size([480.0, 320.0])
            .with_close_button(true);

        ctx.show_viewport_immediate(vp_id, vp_builder, |ui, _class| {
            if ui.input(|i| i.viewport().close_requested()) {
                open = false;
            }
            egui::CentralPanel::default()
                .frame(egui::Frame::central_panel(ui.style()).inner_margin(12))
                .show(ui, |ui| {
                // ---- Toolbar ----
                ui.horizontal_wrapped(|ui| {
                    if ui.button(extras::icon_label_text(crate::theme::Icon::Add, "New…", &icons)).clicked() {
                        self.project.new_open = !self.project.new_open;
                        if self.project.new_open && self.project.new_base_game.is_none() {
                            self.project.new_base_game = self.root.clone();
                        }
                    }
                    if ui.button(extras::icon_label_text(crate::theme::Icon::FolderOpen, "Open…", &icons)).clicked() {
                        action = Some(ProjectAction::OpenDialog);
                    }
                    ui.menu_button("Recent", |ui| {
                        if recent_projects.is_empty() {
                            ui.weak("No recent projects");
                        } else {
                            for p in &recent_projects {
                                if ui.button(p).clicked() {
                                    action = Some(ProjectAction::OpenPath(PathBuf::from(p)));
                                    ui.close();
                                }
                            }
                        }
                    });
                    if let Some(ws) = &self.project.workspace {
                        ui.separator();
                        if ui.button("Check").on_hover_text("Validate folders, installs, sources and targets").clicked() {
                            action = Some(ProjectAction::Validate);
                        }
                        if !ws.project.targets.is_empty()
                            && ui.button("Build all").on_hover_text("Build every target into build/ (and stage if stage_dir is set)").clicked()
                        {
                            action = Some(ProjectAction::BuildAll);
                        }
                        if ui.button("Reveal").on_hover_text("Open workspace folder").clicked() {
                            action = Some(ProjectAction::Reveal(ws.root.clone()));
                        }
                        if ui.button("Close").clicked() {
                            action = Some(ProjectAction::Close);
                        }
                    }
                });

                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);

                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    // ---- New project form ----
                    if self.project.new_open {
                        egui::Frame::group(ui.style())
                            .corner_radius(6)
                            .inner_margin(12)
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.label(egui::RichText::new("CREATE NEW PROJECT").small().strong().color(ui.visuals().weak_text_color()));
                                ui.add_space(8.0);
                                egui::Grid::new("new_project_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                                    ui.label("Project name");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.project.new_name)
                                            .hint_text("my_codol_mod")
                                            .desired_width(280.0),
                                    );
                                    ui.end_row();

                                    ui.label("Target game");
                                    egui::ComboBox::from_id_salt("new_project_target")
                                        .width(280.0)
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
                                            && let Some(dir) = rfd::FileDialog::new().set_title("Choose project workspace folder").pick_folder()
                                        {
                                            if self.project.new_name.trim().is_empty()
                                                && let Some(n) = dir.file_name().map(|s| s.to_string_lossy().into_owned())
                                            {
                                                self.project.new_name = n;
                                            }
                                            self.project.new_dir = Some(dir);
                                        }
                                        match &self.project.new_dir {
                                            Some(p) => ui.label(egui::RichText::new(p.display().to_string()).monospace()),
                                            None => ui.weak("Required — not selected"),
                                        };
                                    });
                                    ui.end_row();

                                    ui.label("Base game install").on_hover_text("Read-only source game folder for stock assets and keys");
                                    ui.horizontal(|ui| {
                                        if ui.button("Choose…").clicked()
                                            && let Some(dir) = rfd::FileDialog::new().set_title("Choose base game folder (read-only)").pick_folder()
                                        {
                                            self.project.new_base_game = Some(dir);
                                        }
                                        if self.project.new_base_game.is_some() && ui.small_button("Clear").clicked() {
                                            self.project.new_base_game = None;
                                        }
                                        match &self.project.new_base_game {
                                            Some(p) => ui.label(egui::RichText::new(p.display().to_string()).monospace()),
                                            None => ui.weak("Optional (read-only)"),
                                        };
                                    });
                                    ui.end_row();

                                    ui.label("Staging folder").on_hover_text("Optional drop-in folder where built zones are copied automatically");
                                    ui.horizontal(|ui| {
                                        if ui.button("Choose…").clicked()
                                            && let Some(dir) = rfd::FileDialog::new().set_title("Choose staging / drop-in folder").pick_folder()
                                        {
                                            self.project.new_stage_dir = Some(dir);
                                        }
                                        if self.project.new_stage_dir.is_some() && ui.small_button("Clear").clicked() {
                                            self.project.new_stage_dir = None;
                                        }
                                        match &self.project.new_stage_dir {
                                            Some(p) => ui.label(egui::RichText::new(p.display().to_string()).monospace()),
                                            None => ui.weak("Optional"),
                                        };
                                    });
                                    ui.end_row();
                                });

                                ui.add_space(12.0);
                                ui.horizontal(|ui| {
                                    let can_create = self.project.new_dir.is_some() && !self.project.new_name.trim().is_empty();
                                    let create_btn = ui
                                        .add_enabled(can_create, egui::Button::new("Create Workspace"))
                                        .on_disabled_hover_text("Enter a project name and choose a workspace folder");
                                    if create_btn.clicked() {
                                        action = Some(ProjectAction::CreateProject);
                                    }
                                    if ui.button("Cancel").clicked() {
                                        self.project.new_open = false;
                                    }
                                });
                            });
                        ui.add_space(8.0);
                    }

                    // ---- Active workspace ----
                    let Some(ws) = &self.project.workspace else {
                        if !self.project.new_open {
                            ui.weak("No project workspace open. Use New… to initialize one, Open… to pick a folder or atlas-project.ini, or drop a project folder onto the window.");
                        }
                        return;
                    };

                    ui.horizontal(|ui| {
                        ui.heading(&ws.project.name);
                        ui.label(egui::RichText::new(ws.project.target.display_name()).color(ui.visuals().hyperlink_color));
                        ui.weak(format!("v{}", ws.project.schema));
                    });
                    ui.weak(ws.root.display().to_string());
                    ui.add_space(6.0);

                    // Paths
                    egui::CollapsingHeader::new("Paths & Installs").default_open(true).show(ui, |ui| {
                        egui::Grid::new("project_paths_grid").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
                            ui.label("Base game");
                            ui.horizontal(|ui| {
                                match &ws.project.base_game {
                                    Some(p) => ui.label(p.display().to_string()),
                                    None => ui.weak("(not set)"),
                                };
                                if ui.small_button("Pick…").clicked() {
                                    action = Some(ProjectAction::PickBaseGame);
                                }
                                if let Some(p) = &ws.project.base_game
                                    && p.is_dir()
                                    && ui.small_button("Browse").on_hover_text("Load this game folder in the asset browser").clicked()
                                {
                                    action = Some(ProjectAction::OpenInBrowser(p.clone()));
                                }
                            });
                            ui.end_row();

                            ui.label("Stage dir");
                            ui.horizontal(|ui| {
                                match &ws.project.stage_dir {
                                    Some(p) => ui.label(p.display().to_string()),
                                    None => ui.weak("(not set)"),
                                };
                                if ui.small_button("Pick…").clicked() {
                                    action = Some(ProjectAction::PickStageDir);
                                }
                                if ws.project.stage_dir.is_some() && ui.small_button("Clear").clicked() {
                                    action = Some(ProjectAction::ClearStageDir);
                                }
                            });
                            ui.end_row();

                            ui.label("Base zones");
                            ui.weak(ws.project.remap.base_zones.join(", "));
                            ui.end_row();
                        });
                    });

                    // Sources
                    egui::CollapsingHeader::new(format!("Porting Sources ({})", ws.project.sources.len()))
                        .default_open(true)
                        .show(ui, |ui| {
                            if ws.project.sources.is_empty() {
                                ui.weak("No source game installs configured yet.");
                            } else {
                                for (i, src) in ws.project.sources.iter().enumerate() {
                                    ui.horizontal(|ui| {
                                        let mut enabled = src.enabled;
                                        if ui.checkbox(&mut enabled, "").changed() {
                                            action = Some(ProjectAction::ToggleSource(i, enabled));
                                        }
                                        ui.strong(&src.id);
                                        ui.weak(format!("[{}]", src.game));
                                        ui.label(src.path.display().to_string());
                                        if src.path.is_dir() && ui.small_button("Browse").clicked() {
                                            action = Some(ProjectAction::OpenInBrowser(src.path.clone()));
                                        }
                                        if ui.small_button("Remove").clicked() {
                                            action = Some(ProjectAction::RemoveSource(src.id.clone()));
                                        }
                                    });
                                }
                            }
                            ui.separator();
                            ui.horizontal_wrapped(|ui| {
                                ui.add(egui::TextEdit::singleline(&mut self.project.src_id).hint_text("id (e.g. mw2)").desired_width(90.0));
                                ui.add(egui::TextEdit::singleline(&mut self.project.src_game).hint_text("game (e.g. iw4)").desired_width(90.0));
                                if ui.small_button("Folder…").clicked()
                                    && let Some(dir) = rfd::FileDialog::new().set_title("Source game folder").pick_folder()
                                {
                                    self.project.src_path = Some(dir);
                                }
                                if let Some(p) = &self.project.src_path {
                                    ui.weak(p.display().to_string());
                                }
                                let can_add = !self.project.src_id.trim().is_empty()
                                    && !self.project.src_game.trim().is_empty()
                                    && self.project.src_path.is_some();
                                if ui.add_enabled(can_add, egui::Button::new("Add source")).clicked() {
                                    action = Some(ProjectAction::AddSource);
                                }
                            });
                        });

                    // Build Targets
                    egui::CollapsingHeader::new(format!("Build Targets ({})", ws.project.targets.len()))
                        .default_open(true)
                        .show(ui, |ui| {
                            if ws.project.targets.is_empty() {
                                ui.weak("No build targets declared.");
                            } else {
                                for tgt in &ws.project.targets {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.strong(&tgt.name);
                                        ui.weak(format!("({})", tgt.kind));
                                        ui.label(tgt.manifest.display().to_string());
                                        if let Some(m) = &tgt.map {
                                            ui.weak(format!("map={}", m.display()));
                                        }
                                        if let Some(bz) = &tgt.base_zone {
                                            ui.weak(format!("base={bz}"));
                                        }
                                        if tgt.pack_iwd {
                                            ui.weak("iwd");
                                        }
                                        if ui.small_button("Build").clicked() {
                                            action = Some(ProjectAction::BuildTarget(tgt.name.clone()));
                                        }
                                        if ui.small_button("Remove").clicked() {
                                            action = Some(ProjectAction::RemoveTarget(tgt.name.clone()));
                                        }
                                    });
                                }
                            }
                            ui.separator();
                            ui.horizontal_wrapped(|ui| {
                                ui.add(egui::TextEdit::singleline(&mut self.project.tgt_name).hint_text("target name").desired_width(110.0));
                                egui::ComboBox::from_id_salt("new_target_kind")
                                    .selected_text(self.project.tgt_kind.code())
                                    .width(64.0)
                                    .show_ui(ui, |ui| {
                                        for k in [TargetKind::Mod, TargetKind::Map, TargetKind::AssetPack] {
                                            ui.selectable_value(&mut self.project.tgt_kind, k, k.code());
                                        }
                                    });
                                ui.add(egui::TextEdit::singleline(&mut self.project.tgt_map).hint_text("map path (opt)").desired_width(120.0));
                                ui.add(egui::TextEdit::singleline(&mut self.project.tgt_base_zone).hint_text("base_zone (opt)").desired_width(110.0));
                                ui.checkbox(&mut self.project.tgt_pack_iwd, "IWD");
                                if ui.add_enabled(!self.project.tgt_name.trim().is_empty(), egui::Button::new("Add target")).clicked() {
                                    action = Some(ProjectAction::AddTarget);
                                }
                            });
                        });

                    // Last build summary
                    if let Some(msg) = &self.project.last_build {
                        egui::CollapsingHeader::new("Last Build").default_open(true).show(ui, |ui| {
                            ui.monospace(msg);
                        });
                    }

                    // Validation report
                    if let Some(report) = &self.project.report {
                        let title = format!(
                            "Validation ({} error(s), {} warning(s))",
                            report.errors(),
                            report.warnings()
                        );
                        egui::CollapsingHeader::new(title).default_open(!report.is_ok() || report.warnings() > 0).show(ui, |ui| {
                            for c in &report.checks {
                                let col = match c.severity {
                                    Severity::Ok => extras::col(colors.success),
                                    Severity::Warn => extras::col(colors.warning),
                                    Severity::Error => extras::col(colors.error),
                                };
                                ui.horizontal(|ui| {
                                    ui.colored_label(col, format!("[{}]", c.severity.tag()));
                                    ui.strong(&c.area);
                                    ui.label(&c.message);
                                });
                            }
                        });
                    }
                });
                });
        });

        self.project_open = open;

        let Some(action) = action else { return };
        match action {
            ProjectAction::OpenDialog => {
                if let Some(dir) = rfd::FileDialog::new().set_title("Open Atlas project folder").pick_folder() {
                    self.open_project(&dir);
                }
            }
            ProjectAction::OpenPath(p) => self.open_project(&p),
            ProjectAction::CreateProject => {
                let Some(dir) = self.project.new_dir.clone() else { return };
                let name = self.project.new_name.trim().to_string();
                let target = self.project.new_target;
                let base_game = self.project.new_base_game.clone();
                let stage_dir = self.project.new_stage_dir.clone();
                match Workspace::init(&dir, &name, target, base_game, stage_dir) {
                    Ok(ws) => {
                        self.project.new_open = false;
                        self.project.new_name.clear();
                        self.project.new_dir = None;
                        self.project.new_base_game = None;
                        self.project.new_stage_dir = None;
                        self.open_project(&ws.root);
                    }
                    Err(e) => self.toast(ToastKind::Error, format!("Could not create project: {e:#}")),
                }
            }
            ProjectAction::Close => self.close_project(),
            ProjectAction::Validate => self.validate_active_project(),
            ProjectAction::Reveal(p) => workflow::reveal(&p),
            ProjectAction::PickBaseGame => {
                if let Some(dir) = rfd::FileDialog::new().set_title("Base game folder (read-only)").pick_folder()
                    && let Some(ws) = self.project.workspace.as_mut()
                {
                    ws.project.base_game = Some(dir);
                    self.save_and_validate_project();
                }
            }
            ProjectAction::OpenInBrowser(p) => self.open_root(p),
            ProjectAction::PickStageDir => {
                if let Some(dir) = rfd::FileDialog::new().set_title("Staging / drop-in folder").pick_folder()
                    && let Some(ws) = self.project.workspace.as_mut()
                {
                    ws.project.stage_dir = Some(dir);
                    self.save_and_validate_project();
                }
            }
            ProjectAction::ClearStageDir => {
                if let Some(ws) = self.project.workspace.as_mut() {
                    ws.project.stage_dir = None;
                    self.save_and_validate_project();
                }
            }
            ProjectAction::ToggleSource(idx, enabled) => {
                if let Some(ws) = self.project.workspace.as_mut()
                    && let Some(src) = ws.project.sources.get_mut(idx)
                {
                    src.enabled = enabled;
                    self.save_and_validate_project();
                }
            }
            ProjectAction::RemoveSource(id) => {
                if let Some(ws) = self.project.workspace.as_mut()
                    && ws.remove_source(&id)
                {
                    self.save_and_validate_project();
                }
            }
            ProjectAction::AddSource => {
                let id = self.project.src_id.trim().to_string();
                let game = self.project.src_game.trim().to_string();
                let Some(path) = self.project.src_path.clone() else { return };
                if let Some(ws) = self.project.workspace.as_mut() {
                    match ws.add_source(SourceInstall { id, game, path, enabled: true }) {
                        Ok(()) => {
                            self.project.src_id.clear();
                            self.project.src_game.clear();
                            self.project.src_path = None;
                            self.save_and_validate_project();
                        }
                        Err(e) => self.toast(ToastKind::Error, format!("{e:#}")),
                    }
                }
            }
            ProjectAction::RemoveTarget(name) => {
                if let Some(ws) = self.project.workspace.as_mut()
                    && ws.remove_target(&name)
                {
                    self.save_and_validate_project();
                }
            }
            ProjectAction::BuildTarget(name) => {
                if let Some(ws) = &self.project.workspace {
                    let opts = crate::zone::linker::BuildOptions {
                        stage: ws.project.stage_dir.is_some(),
                        dry_run: false,
                    };
                    match crate::zone::linker::build_target(ws, Some(&name), opts) {
                        Ok(r) => {
                            let summary = format_build_summary(&[r]);
                            self.project.last_build = Some(summary.clone());
                            self.toast(ToastKind::Ok, format!("Built target '{name}'"));
                            crate::log::log(summary);
                        }
                        Err(e) => {
                            let msg = format!("Build failed for '{name}': {e:#}");
                            self.project.last_build = Some(msg.clone());
                            self.toast(ToastKind::Error, msg);
                        }
                    }
                }
            }
            ProjectAction::BuildAll => self.build_all_project_targets(),
            ProjectAction::AddTarget => {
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
                            self.save_and_validate_project();
                        }
                        Err(e) => self.toast(ToastKind::Error, format!("{e:#}")),
                    }
                }
            }
        }
    }
}

fn format_build_summary(reports: &[crate::zone::linker::BuildReport]) -> String {
    reports.iter().map(crate::zone::linker::BuildReport::summary).collect::<Vec<_>>().join("\n")
}
