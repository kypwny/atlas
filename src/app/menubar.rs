//! Slim cross-platform top menu bar (`File · Edit · View · Project · Tools · Help`).
//! Keeps global commands out of the workspace tab strip so tabs stay focused on navigation.

use super::*;
use crate::settings::TabStrip;

impl App {
    pub(super) fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let mut open_project_dir: Option<PathBuf> = None;
        let mut open_fastfile_path: Option<PathBuf> = None;
        let mut open_game_dir: Option<PathBuf> = None;
        let mut export_archive_to: Option<PathBuf> = None;
        let mut import_archive_pair: Option<(PathBuf, PathBuf)> = None;
        let mut new_project = false;
        let mut check_project = false;
        let mut build_all = false;
        let mut reveal_project: Option<PathBuf> = None;
        let mut close_project = false;
        let mut theme_pick: Option<String> = None;
        let mut save_settings = false;
        let mut close_app = false;

        let recent_projects = self.settings.recent_projects.clone();
        let recent_games = self.settings.recent.clone();
        let has_root = self.root.is_some();
        let has_project = self.project.workspace.is_some();
        let project_targets = self
            .project
            .workspace
            .as_ref()
            .map_or(0, |ws| ws.project.targets.len());
        let project_root = self.project.workspace.as_ref().map(|ws| ws.root.clone());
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

        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("New Project…").clicked() {
                    new_project = true;
                    ui.close();
                }
                if ui.button("Open Project…").clicked() {
                    if let Some(dir) = rfd::FileDialog::new().set_title("Open Atlas project folder").pick_folder() {
                        open_project_dir = Some(dir);
                    }
                    ui.close();
                }
                if ui
                    .add_enabled(has_project, egui::Button::new("Export Project Archive…"))
                    .on_hover_text("Save workspace as an unencrypted, Deflate-compressed .atlasproj (excludes build/ and binaries)")
                    .clicked()
                {
                    let default_name = self
                        .project
                        .label()
                        .map(|n| format!("{n}.{}", crate::project::PROJECT_ARCHIVE_EXT))
                        .unwrap_or_else(|| format!("project.{}", crate::project::PROJECT_ARCHIVE_EXT));
                    if let Some(out) = rfd::FileDialog::new()
                        .set_title("Export project archive")
                        .set_file_name(&default_name)
                        .add_filter("Atlas Project Archive", &[crate::project::PROJECT_ARCHIVE_EXT])
                        .save_file()
                    {
                        export_archive_to = Some(out);
                    }
                    ui.close();
                }
                if ui.button("Import Project Archive…").clicked() {
                    if let Some(arc) = rfd::FileDialog::new()
                        .set_title("Import Atlas project archive")
                        .add_filter("Atlas Project Archive", &[crate::project::PROJECT_ARCHIVE_EXT, "zip"])
                        .pick_file()
                        && let Some(dest) = rfd::FileDialog::new()
                            .set_title("Choose destination folder for imported project")
                            .pick_folder()
                    {
                        import_archive_pair = Some((arc, dest));
                    }
                    ui.close();
                }
                if ui
                    .button("Load Map…")
                    .on_hover_text("Open a map fastfile (.ff) immediately without scanning the full game")
                    .clicked()
                {
                    if let Some(ff) = rfd::FileDialog::new()
                        .set_title("Load map fastfile (.ff)")
                        .add_filter("Fastfile", &["ff"])
                        .pick_file()
                    {
                        open_fastfile_path = Some(ff);
                    }
                    ui.close();
                }
                if ui.button("Open Game Folder…").clicked() {
                    if let Some(dir) = rfd::FileDialog::new().set_title("Game folder").pick_folder() {
                        open_game_dir = Some(dir);
                    }
                    ui.close();
                }
                ui.separator();
                ui.menu_button("Recent Projects", |ui| {
                    if recent_projects.is_empty() {
                        ui.weak("No recent projects");
                    } else {
                        for p in &recent_projects {
                            if ui.button(p).clicked() {
                                open_project_dir = Some(PathBuf::from(p));
                                ui.close();
                            }
                        }
                    }
                });
                ui.menu_button("Recent Games", |ui| {
                    if recent_games.is_empty() {
                        ui.weak("No recent folders");
                    } else {
                        for g in &recent_games {
                            if ui.button(g).clicked() {
                                open_game_dir = Some(PathBuf::from(g));
                                ui.close();
                            }
                        }
                    }
                });
                if ui.add_enabled(has_root, egui::Button::new("Rescan Game Folder")).clicked() {
                    open_game_dir = self.root.clone();
                    ui.close();
                }
                ui.separator();
                if ui.button("Exit").clicked() {
                    close_app = true;
                    ui.close();
                }
            });

            ui.menu_button("Edit", |ui| {
                if ui
                    .add(egui::Button::new("Settings…").shortcut_text("Ctrl+,"))
                    .clicked()
                {
                    self.settings_open = true;
                    ui.close();
                }
            });

            ui.menu_button("View", |ui| {
                if ui
                    .add(egui::Button::new("Command Palette…").shortcut_text("Ctrl+K"))
                    .clicked()
                {
                    self.palette.toggle();
                    ui.close();
                }
                ui.separator();
                if ui
                    .checkbox(&mut self.settings.layout.details_open, "Details Panel")
                    .changed()
                {
                    save_settings = true;
                }
                if ui
                    .checkbox(&mut self.settings.layout.map_zones_open, "Map Zones Panel")
                    .changed()
                {
                    save_settings = true;
                }
                ui.menu_button("Tab Strip Position", |ui| {
                    if ui
                        .selectable_value(&mut self.settings.layout.tab_strip, TabStrip::Top, "Top")
                        .changed()
                    {
                        save_settings = true;
                        ui.close();
                    }
                    if ui
                        .selectable_value(&mut self.settings.layout.tab_strip, TabStrip::Bottom, "Bottom")
                        .changed()
                    {
                        save_settings = true;
                        ui.close();
                    }
                });
                ui.menu_button("Theme", |ui| {
                    for (code, label) in &themes {
                        let selected = self.settings.theme == *code;
                        if ui.selectable_label(selected, label).clicked() {
                            theme_pick = Some(code.clone());
                            ui.close();
                        }
                    }
                });
                ui.separator();
                if ui.checkbox(&mut self.project_open, "Project Workspace").clicked() {
                    ui.close();
                }
                if ui.checkbox(&mut self.games_open, "Games").clicked() {
                    ui.close();
                }
                if ui.checkbox(&mut self.log_open, "Log").clicked() {
                    ui.close();
                }
            });

            ui.menu_button("Project", |ui| {
                if ui.button("Open Workspace Window…").clicked() {
                    self.project_open = true;
                    ui.close();
                }
                ui.separator();
                if ui
                    .add_enabled(has_project, egui::Button::new("Check Workspace"))
                    .clicked()
                {
                    check_project = true;
                    ui.close();
                }
                if ui
                    .add_enabled(has_project && project_targets > 0, egui::Button::new("Build All Targets"))
                    .clicked()
                {
                    build_all = true;
                    ui.close();
                }
                if ui
                    .add_enabled(has_project, egui::Button::new("Reveal Workspace Folder"))
                    .clicked()
                {
                    reveal_project = project_root.clone();
                    ui.close();
                }
                if ui
                    .add_enabled(has_project, egui::Button::new("Close Project"))
                    .clicked()
                {
                    close_project = true;
                    ui.close();
                }
            });

            ui.menu_button("Tools", |ui| {
                if ui.button("DDS to IWI…").clicked() {
                    self.convert.open = true;
                    ui.close();
                }
                if ui.button("Pack IWD…").clicked() {
                    self.iwd.open = true;
                    ui.close();
                }
            });

            ui.menu_button("Help", |ui| {
                if ui
                    .add(egui::Button::new("Keyboard Shortcuts").shortcut_text("F1"))
                    .clicked()
                {
                    self.help_open = true;
                    ui.close();
                }
            });
        });

        if new_project {
            self.project_open = true;
            self.project.open_new_form(self.root.clone());
        }
        if let Some(dir) = open_project_dir {
            self.open_project(&dir);
            self.project_open = true;
        }
        if let Some(out) = export_archive_to
            && let Some(ws) = &self.project.workspace
        {
            match ws.export_archive(&out, crate::project::ExportOptions::default()) {
                Ok(rep) => {
                    let msg = format!(
                        "Exported {} file(s) ({} -> {} bytes, {} skipped) to {}",
                        rep.files,
                        rep.bytes_raw,
                        rep.bytes_compressed,
                        rep.skipped,
                        out.display()
                    );
                    crate::log::log(&msg);
                    self.toast(ToastKind::Ok, msg);
                }
                Err(e) => self.toast(ToastKind::Error, format!("Export failed: {e:#}")),
            }
        }
        if let Some((arc, dest)) = import_archive_pair {
            match crate::project::Workspace::import_archive(&arc, &dest, false) {
                Ok(ws) => {
                    self.open_project(&ws.root);
                    self.project_open = true;
                }
                Err(e) => self.toast(ToastKind::Error, format!("Import failed: {e:#}")),
            }
        }
        if let Some(ff) = open_fastfile_path {
            self.open_fastfile(ff);
        }
        if let Some(dir) = open_game_dir {
            self.open_root(dir);
        }
        if check_project {
            self.project_open = true;
            self.validate_active_project();
        }
        if build_all {
            self.project_open = true;
            self.build_all_project_targets();
        }
        if let Some(p) = reveal_project {
            workflow::reveal(&p);
        }
        if close_project {
            self.close_project();
        }
        if let Some(code) = theme_pick {
            self.settings.theme = code;
            self.save_settings();
            self.refresh_theme();
        } else if save_settings {
            self.save_settings();
        }
        if close_app {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}
