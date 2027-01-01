//! Clean Welcome / Start screen shown when Atlas opens in a blank workspace.

use super::*;

impl App {
    pub(super) fn welcome_ui(&mut self, ui: &mut egui::Ui) {
        let colors = self.theme.colors.clone();
        let icons = self.theme.icons.clone();
        let recent_projects = self.settings.recent_projects.clone();
        let recent_games = self.settings.recent.clone();

        let mut open_project: Option<PathBuf> = None;
        let mut open_fastfile: Option<PathBuf> = None;
        let mut open_game: Option<PathBuf> = None;
        let mut new_project = false;

        ui.vertical_centered(|ui| {
            let top_pad = (ui.available_height() * 0.14).clamp(24.0, 96.0);
            ui.add_space(top_pad);

            ui.heading(egui::RichText::new("Atlas").size(32.0).strong());
            ui.label(
                egui::RichText::new(format!(
                    "Call of Duty Asset & Mapping SDK · v{}",
                    env!("CARGO_PKG_VERSION")
                ))
                .color(ui.visuals().weak_text_color()),
            );
            ui.add_space(24.0);

            let card_w = ui.available_width().min(720.0);
            egui::Frame::new()
                .fill(extras::col(colors.panel_fill))
                .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(colors.text[0], colors.text[1], colors.text[2], 32)))
                .corner_radius(8)
                .inner_margin(24)
                .show(ui, |ui| {
                    ui.set_width((card_w - 48.0).max(280.0));
                    ui.columns(2, |cols| {
                        // Left column: primary start actions
                        let left = &mut cols[0];
                        left.label(egui::RichText::new("START").small().strong().color(left.visuals().weak_text_color()));
                        left.add_space(8.0);

                        let action_btn = |ui: &mut egui::Ui, icon, label: &str| {
                            ui.add_sized(
                                [ui.available_width(), 32.0],
                                egui::Button::new(extras::icon_label_text(icon, label, &icons)),
                            )
                        };

                        if action_btn(left, crate::theme::Icon::Add, "New Project…").clicked() {
                            new_project = true;
                        }
                        left.add_space(4.0);
                        if action_btn(left, crate::theme::Icon::Pack, "Open Project…").clicked()
                            && let Some(dir) = rfd::FileDialog::new().set_title("Open Atlas project folder").pick_folder()
                        {
                            open_project = Some(dir);
                        }
                        left.add_space(4.0);
                        if action_btn(left, crate::theme::Icon::FolderOpen, "Load Map…")
                            .on_hover_text("Open a map fastfile (.ff) immediately without scanning the full game")
                            .clicked()
                            && let Some(ff) = rfd::FileDialog::new()
                                .set_title("Load map fastfile (.ff)")
                                .add_filter("Fastfile", &["ff"])
                                .pick_file()
                        {
                            open_fastfile = Some(ff);
                        }
                        left.add_space(4.0);
                        if action_btn(left, crate::theme::Icon::FolderOpen, "Open Game Folder…").clicked()
                            && let Some(dir) = rfd::FileDialog::new().set_title("Game folder").pick_folder()
                        {
                            open_game = Some(dir);
                        }
                        left.add_space(12.0);
                        left.label(egui::RichText::new("UTILITIES").small().strong().color(left.visuals().weak_text_color()));
                        left.add_space(6.0);
                        left.horizontal(|ui| {
                            if ui.button(extras::icon_label_text(crate::theme::Icon::Convert, "DDS to IWI…", &icons)).clicked() {
                                self.convert.open = true;
                            }
                            if ui.button(extras::icon_label_text(crate::theme::Icon::Pack, "Pack IWD…", &icons)).clicked() {
                                self.iwd.open = true;
                            }
                        });
                        left.add_space(10.0);
                        left.weak("Tip: drag a .ff fastfile, game folder, or atlas-project.ini anywhere onto this window.");

                        // Right column: recent projects and game installs
                        let right = &mut cols[1];
                        right.label(egui::RichText::new("RECENT PROJECTS").small().strong().color(right.visuals().weak_text_color()));
                        right.add_space(6.0);
                        if recent_projects.is_empty() {
                            right.weak("No recent projects yet.");
                        } else {
                            for p in recent_projects.iter().take(4) {
                                let name = PathBuf::from(p)
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| p.clone());
                                if right.link(name).on_hover_text(p).clicked() {
                                    open_project = Some(PathBuf::from(p));
                                }
                            }
                        }

                        right.add_space(14.0);
                        right.label(egui::RichText::new("RECENT GAME FOLDERS").small().strong().color(right.visuals().weak_text_color()));
                        right.add_space(6.0);
                        if recent_games.is_empty() {
                            right.weak("No recent folders yet.");
                        } else {
                            for g in recent_games.iter().take(6) {
                                let label = PathBuf::from(g)
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| g.clone());
                                if right.link(label).on_hover_text(g).clicked() {
                                    open_game = Some(PathBuf::from(g));
                                }
                            }
                        }
                    });
                });

            ui.add_space(16.0);
            ui.weak("Read-only game installs · CoDOL-first SDK · Ctrl+, Settings · F1 Shortcuts");
        });

        if new_project {
            self.switch_workspace(crate::settings::SdkWorkspace::BuildZone);
            self.project.open_new_form(None);
        }
        if let Some(dir) = open_project {
            self.open_project(&dir);
            self.switch_workspace(crate::settings::SdkWorkspace::BuildZone);
        }
        if let Some(ff) = open_fastfile {
            self.open_fastfile(ff);
        }
        if let Some(dir) = open_game {
            self.open_root(dir);
        }
    }
}
