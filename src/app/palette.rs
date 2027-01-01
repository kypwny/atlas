//! Keyboard-first Command Palette (`Ctrl+K`), following VS Code / Blender / Unreal ergonomics
//! and the strict 4-zone, theme-only rules in `docs/ui-guidelines.md`.

use super::*;
use eframe::egui::Key;

#[derive(Default)]
pub(super) struct PaletteState {
    pub(super) open: bool,
    pub(super) query: String,
    pub(super) selected: usize,
    pub(super) focus_input: bool,
}

impl PaletteState {
    pub(super) fn toggle(&mut self) {
        self.open = !self.open;
        if self.open {
            self.query.clear();
            self.selected = 0;
            self.focus_input = true;
        }
    }
}

#[derive(Clone)]
enum PaletteAction {
    SwitchWorkspace(crate::settings::SdkWorkspace),
    SwitchTab(TabId),
    NewProject,
    OpenProject,
    ExportProject,
    ImportProject,
    CheckProject,
    BuildAll,
    CloseProject,
    OpenGameFolder,
    RescanGame,
    OpenConvert,
    OpenIwd,
    OpenGames,
    ToggleDrawer,
    OpenSettings,
    OpenHelp,
    ToggleDetails,
    ToggleZones,
    SetTheme(String),
}

struct PaletteItem {
    group: &'static str,
    label: String,
    shortcut: &'static str,
    action: PaletteAction,
}

fn available_themes() -> Vec<(String, String)> {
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

impl App {
    pub(super) fn palette_window(&mut self, ctx: &egui::Context) {
        if !self.palette.open {
            return;
        }

        let has_root = self.root.is_some();
        let has_project = self.project.workspace.is_some();
        let has_targets = self
            .project
            .workspace
            .as_ref()
            .is_some_and(|ws| !ws.project.targets.is_empty());

        let mut items: Vec<PaletteItem> = vec![
            PaletteItem { group: "Workspace", label: "1. Library: Images".into(), shortcut: "Ctrl+1", action: PaletteAction::SwitchTab(TabId::Images) },
            PaletteItem { group: "Workspace", label: "1. Library: Materials".into(), shortcut: "", action: PaletteAction::SwitchTab(TabId::Materials) },
            PaletteItem { group: "Workspace", label: "1. Library: Models".into(), shortcut: "", action: PaletteAction::SwitchTab(TabId::Models) },
            PaletteItem { group: "Workspace", label: "1. Library: Animations".into(), shortcut: "", action: PaletteAction::SwitchTab(TabId::Animations) },
            PaletteItem { group: "Workspace", label: "1. Library: Scripts & Tables".into(), shortcut: "", action: PaletteAction::SwitchTab(TabId::Data) },
            PaletteItem { group: "Workspace", label: "2. World: Map Editor & Porter".into(), shortcut: "Ctrl+2", action: PaletteAction::SwitchWorkspace(crate::settings::SdkWorkspace::World) },
            PaletteItem { group: "Workspace", label: "3. Weapons: Viewmodel & Rig Studio".into(), shortcut: "Ctrl+3", action: PaletteAction::SwitchWorkspace(crate::settings::SdkWorkspace::Weapons) },
            PaletteItem { group: "Workspace", label: "4. FX & Audio: Effects Stage".into(), shortcut: "Ctrl+4", action: PaletteAction::SwitchTab(TabId::Effects) },
            PaletteItem { group: "Workspace", label: "4. FX & Audio: Sounds & Aliases".into(), shortcut: "", action: PaletteAction::SwitchTab(TabId::Sounds) },
            PaletteItem { group: "Workspace", label: "5. Build & Zone: Linker, Unlinker & Porter".into(), shortcut: "Ctrl+5", action: PaletteAction::SwitchWorkspace(crate::settings::SdkWorkspace::BuildZone) },
            PaletteItem { group: "Project", label: "New Project…".into(), shortcut: "", action: PaletteAction::NewProject },
            PaletteItem { group: "Project", label: "Open Project…".into(), shortcut: "", action: PaletteAction::OpenProject },
            PaletteItem { group: "Project", label: "Import Project Archive…".into(), shortcut: "", action: PaletteAction::ImportProject },
        ];
        if has_project {
            items.push(PaletteItem { group: "Project", label: "Export Project Archive…".into(), shortcut: "", action: PaletteAction::ExportProject });
            items.push(PaletteItem { group: "Project", label: "Check Workspace".into(), shortcut: "", action: PaletteAction::CheckProject });
            if has_targets {
                items.push(PaletteItem { group: "Project", label: "Build All Targets".into(), shortcut: "", action: PaletteAction::BuildAll });
            }
            items.push(PaletteItem { group: "Project", label: "Close Project".into(), shortcut: "", action: PaletteAction::CloseProject });
        }
        items.push(PaletteItem { group: "File", label: "Open Game Folder…".into(), shortcut: "", action: PaletteAction::OpenGameFolder });
        if has_root {
            items.push(PaletteItem { group: "File", label: "Rescan Game Folder".into(), shortcut: "", action: PaletteAction::RescanGame });
        }
        items.push(PaletteItem { group: "Tools", label: "DDS to IWI…".into(), shortcut: "", action: PaletteAction::OpenConvert });
        items.push(PaletteItem { group: "Tools", label: "Pack IWD…".into(), shortcut: "", action: PaletteAction::OpenIwd });
        items.push(PaletteItem { group: "View", label: "Toggle Details Panel".into(), shortcut: "", action: PaletteAction::ToggleDetails });
        items.push(PaletteItem { group: "View", label: "Toggle Map Zones Panel".into(), shortcut: "", action: PaletteAction::ToggleZones });
        items.push(PaletteItem { group: "View", label: "Open Games Window".into(), shortcut: "", action: PaletteAction::OpenGames });
        items.push(PaletteItem { group: "View", label: "Toggle Bottom Drawer (Problems / Log / Diff)".into(), shortcut: "Ctrl+`", action: PaletteAction::ToggleDrawer });
        items.push(PaletteItem { group: "Edit", label: "Settings…".into(), shortcut: "Ctrl+,", action: PaletteAction::OpenSettings });
        items.push(PaletteItem { group: "Help", label: "Keyboard Shortcuts".into(), shortcut: "F1", action: PaletteAction::OpenHelp });
        for (code, label) in available_themes() {
            items.push(PaletteItem {
                group: "Theme",
                label: format!("Switch Theme: {label}"),
                shortcut: "",
                action: PaletteAction::SetTheme(code),
            });
        }

        let needle = self.palette.query.trim().to_ascii_lowercase();
        let filtered: Vec<usize> = items
            .iter()
            .enumerate()
            .filter(|(_, it)| {
                needle.is_empty()
                    || it.label.to_ascii_lowercase().contains(&needle)
                    || it.group.to_ascii_lowercase().contains(&needle)
            })
            .map(|(i, _)| i)
            .collect();

        if self.palette.selected >= filtered.len() {
            self.palette.selected = filtered.len().saturating_sub(1);
        }

        let mut close = false;
        let mut run: Option<PaletteAction> = None;

        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            close = true;
        }
        if ctx.input(|i| i.key_pressed(Key::ArrowDown)) && !filtered.is_empty() {
            self.palette.selected = (self.palette.selected + 1).min(filtered.len() - 1);
        }
        if ctx.input(|i| i.key_pressed(Key::ArrowUp)) && !filtered.is_empty() {
            self.palette.selected = self.palette.selected.saturating_sub(1);
        }
        if ctx.input(|i| i.key_pressed(Key::Enter))
            && let Some(&idx) = filtered.get(self.palette.selected)
        {
            run = Some(items[idx].action.clone());
            close = true;
        }

        let colors = self.theme.colors.clone();
        egui::Area::new(egui::Id::unique("command_palette"))
            .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 64.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(extras::col(colors.window_fill))
                    .stroke(egui::Stroke::new(1.0, extras::col3(colors.accent)))
                    .corner_radius(8)
                    .inner_margin(12)
                    .show(ui, |ui| {
                        ui.set_width(480.0);
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut self.palette.query)
                                .hint_text("Type a command or workspace… (Esc to close)")
                                .desired_width(f32::INFINITY),
                        );
                        if self.palette.focus_input {
                            resp.request_focus();
                            self.palette.focus_input = false;
                        }
                        ui.add_space(8.0);
                        egui::ScrollArea::vertical()
                            .max_height(320.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                if filtered.is_empty() {
                                    ui.weak("No matching commands.");
                                } else {
                                    for (pos, &idx) in filtered.iter().enumerate() {
                                        let it = &items[idx];
                                        let selected = pos == self.palette.selected;
                                        let row = ui
                                            .horizontal(|ui| {
                                                ui.set_width(ui.available_width());
                                                let text = format!("{}  ›  {}", it.group, it.label);
                                                let r = ui.selectable_label(selected, text);
                                                if !it.shortcut.is_empty() {
                                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                        ui.weak(egui::RichText::new(it.shortcut).monospace().small());
                                                    });
                                                }
                                                r
                                            })
                                            .inner;
                                        if row.clicked() {
                                            run = Some(it.action.clone());
                                            close = true;
                                        }
                                    }
                                }
                            });
                    });
            });

        if close {
            self.palette.open = false;
        }
        let Some(action) = run else { return };
        match action {
            PaletteAction::SwitchWorkspace(ws) => self.switch_workspace(ws),
            PaletteAction::SwitchTab(tab) => {
                self.set_active_tab(tab);
                self.settings.last_tab = tab;
                self.save_settings();
            }
            PaletteAction::NewProject => {
                self.switch_workspace(crate::settings::SdkWorkspace::BuildZone);
                self.project.open_new_form(self.root.clone());
            }
            PaletteAction::OpenProject => {
                if let Some(dir) = rfd::FileDialog::new().set_title("Open Atlas project folder").pick_folder() {
                    self.open_project(&dir);
                    self.switch_workspace(crate::settings::SdkWorkspace::BuildZone);
                }
            }
            PaletteAction::ExportProject => {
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
                    && let Some(ws) = &self.project.workspace
                {
                    match ws.export_archive(&out, crate::project::ExportOptions::default()) {
                        Ok(rep) => self.toast(ToastKind::Ok, format!("Exported {} file(s) to {}", rep.files, out.display())),
                        Err(e) => self.toast(ToastKind::Error, format!("Export failed: {e:#}")),
                    }
                }
            }
            PaletteAction::ImportProject => {
                if let Some(arc) = rfd::FileDialog::new()
                    .set_title("Import Atlas project archive")
                    .add_filter("Atlas Project Archive", &[crate::project::PROJECT_ARCHIVE_EXT, "zip"])
                    .pick_file()
                    && let Some(dest) = rfd::FileDialog::new()
                        .set_title("Choose destination folder for imported project")
                        .pick_folder()
                {
                    match crate::project::Workspace::import_archive(&arc, &dest, false) {
                        Ok(ws) => {
                            self.open_project(&ws.root);
                            self.switch_workspace(crate::settings::SdkWorkspace::BuildZone);
                        }
                        Err(e) => self.toast(ToastKind::Error, format!("Import failed: {e:#}")),
                    }
                }
            }
            PaletteAction::CheckProject => {
                self.switch_workspace(crate::settings::SdkWorkspace::BuildZone);
                self.validate_active_project();
            }
            PaletteAction::BuildAll => {
                self.switch_workspace(crate::settings::SdkWorkspace::BuildZone);
                self.build_all_project_targets();
            }
            PaletteAction::CloseProject => self.close_project(),
            PaletteAction::OpenGameFolder => {
                if let Some(dir) = rfd::FileDialog::new().set_title("Game folder").pick_folder() {
                    self.open_root(dir);
                }
            }
            PaletteAction::RescanGame => {
                if let Some(r) = self.root.clone() {
                    self.open_root(r);
                }
            }
            PaletteAction::OpenConvert => self.convert.open = true,
            PaletteAction::OpenIwd => self.iwd.open = true,
            PaletteAction::OpenGames => self.games_open = true,
            PaletteAction::ToggleDrawer => self.drawer.toggle(),
            PaletteAction::OpenSettings => self.settings_open = true,
            PaletteAction::OpenHelp => self.help_open = true,
            PaletteAction::ToggleDetails => {
                self.settings.layout.details_open = !self.settings.layout.details_open;
                self.save_settings();
            }
            PaletteAction::ToggleZones => {
                self.settings.layout.map_zones_open = !self.settings.layout.map_zones_open;
                self.save_settings();
            }
            PaletteAction::SetTheme(code) => {
                self.settings.theme = code;
                self.save_settings();
                self.refresh_theme();
            }
        }
    }
}
