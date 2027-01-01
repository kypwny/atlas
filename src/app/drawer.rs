//! Collapsible SDK Bottom Drawer (`` Ctrl+` ``): unified `Problems`, `Port Queue`, `Zone Diff`,
//! `Output Log`, and `Live Link` console docked cleanly above the footer status bar.

use super::{App, ToastKind, extras, workflow};
use crate::project::Severity;
use crate::settings::SdkWorkspace;
use eframe::egui;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum DrawerTab {
    #[default]
    Problems,
    PortQueue,
    ZoneDiff,
    OutputLog,
    LiveLink,
}

impl DrawerTab {
    pub(super) const ALL: [(Self, &'static str); 5] = [
        (Self::Problems, "Problems"),
        (Self::PortQueue, "Port Queue"),
        (Self::ZoneDiff, "Zone Diff"),
        (Self::OutputLog, "Output Log"),
        (Self::LiveLink, "Live Link"),
    ];
}

pub(super) struct DrawerState {
    pub(super) open: bool,
    pub(super) tab: DrawerTab,
    pub(super) height: f32,
    pub(super) log_filter: String,
    pub(super) reload_cmd: String,
    ported_cache_root: Option<std::path::PathBuf>,
    ported_cache_at: Option<std::time::Instant>,
    ported_cache_lines: Vec<String>,
}

impl Default for DrawerState {
    fn default() -> Self {
        Self {
            open: false,
            tab: DrawerTab::Problems,
            height: 216.0,
            log_filter: String::new(),
            reload_cmd: "map_restart".to_string(),
            ported_cache_root: None,
            ported_cache_at: None,
            ported_cache_lines: Vec::new(),
        }
    }
}

impl DrawerState {
    pub(super) const fn toggle(&mut self) {
        self.open = !self.open;
    }

    pub(super) const fn open_tab(&mut self, tab: DrawerTab) {
        self.tab = tab;
        self.open = true;
    }
}

impl App {
    /// Counts active errors and warnings across the open project workspace and active map editor.
    pub(super) fn problem_counts(&self) -> (usize, usize) {
        let mut errs = 0usize;
        let mut warns = 0usize;
        if let Some(rep) = &self.project.report {
            errs += rep.errors();
            warns += rep.warnings();
        }
        if let Some((me, mw)) = self.mapview.validation_counts() {
            errs += me;
            warns += mw;
        }
        for issue in &self.build_zone.closure_issues {
            match issue.severity {
                crate::zone::backend::IssueSeverity::Error => errs += 1,
                crate::zone::backend::IssueSeverity::Warn => warns += 1,
            }
        }
        (errs, warns)
    }

    pub(super) fn bottom_drawer_ui(&mut self, ui: &mut egui::Ui) {
        let (errs, warns) = self.problem_counts();
        self.refresh_ported_manifest_cache();
        let ported_count = self.drawer.ported_cache_lines.len();
        let mut switch_to_build = false;
        let mut close_drawer = false;

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            for (tab, base_label) in DrawerTab::ALL {
                let label = match tab {
                    DrawerTab::Problems if errs + warns > 0 => format!("{base_label} ({})", errs + warns),
                    DrawerTab::PortQueue if ported_count > 0 => format!("{base_label} ({ported_count})"),
                    DrawerTab::Problems
                    | DrawerTab::PortQueue
                    | DrawerTab::ZoneDiff
                    | DrawerTab::OutputLog
                    | DrawerTab::LiveLink => base_label.to_string(),
                };
                if ui.selectable_label(self.drawer.tab == tab, label).clicked() {
                    self.drawer.tab = tab;
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button(extras::icon_label_text(crate::theme::Icon::Close, "Hide", &self.theme.icons))
                    .on_hover_text("Collapse bottom drawer (Ctrl+`)")
                    .clicked()
                {
                    close_drawer = true;
                }
                if self.drawer.tab == DrawerTab::OutputLog {
                    if ui.small_button("Clear").clicked() {
                        crate::log::clear();
                    }
                    if ui.small_button("Copy").clicked() {
                        ui.ctx().copy_text(crate::log::lines().join("\n"));
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut self.drawer.log_filter)
                            .hint_text("Filter log…")
                            .desired_width(140.0),
                    );
                } else if matches!(self.drawer.tab, DrawerTab::Problems | DrawerTab::PortQueue)
                    && self.workspace != SdkWorkspace::BuildZone
                    && ui.small_button("Open Build & Zone").clicked()
                {
                    switch_to_build = true;
                }
            });
        });
        ui.separator();

        match self.drawer.tab {
            DrawerTab::Problems => self.drawer_problems_body(ui),
            DrawerTab::PortQueue => self.drawer_port_queue_body(ui, &mut switch_to_build),
            DrawerTab::ZoneDiff => self.drawer_zone_diff_body(ui),
            DrawerTab::OutputLog => self.drawer_log_body(ui),
            DrawerTab::LiveLink => self.drawer_livelink_body(ui),
        }

        if switch_to_build {
            self.workspace = SdkWorkspace::BuildZone;
        }
        if close_drawer {
            self.drawer.open = false;
        }
    }

    fn drawer_problems_body(&self, ui: &mut egui::Ui) {
        let colors = self.theme.colors.clone();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let mut shown = 0usize;
            if let Some(report) = &self.project.report {
                for c in &report.checks {
                    if c.severity == Severity::Ok {
                        continue;
                    }
                    shown += 1;
                    let col = match c.severity {
                        Severity::Ok => extras::col(colors.success),
                        Severity::Warn => extras::col(colors.warning),
                        Severity::Error => extras::col(colors.error),
                    };
                    ui.horizontal(|ui| {
                        ui.colored_label(col, format!("[{}]", c.severity.tag()));
                        ui.strong(format!("project:{}", c.area));
                        ui.label(&c.message);
                    });
                }
            }
            for (is_err, area, msg) in self.mapview.validation_rows() {
                shown += 1;
                let col = if is_err { extras::col(colors.error) } else { extras::col(colors.warning) };
                let tag = if is_err { "[ERR]" } else { "[WARN]" };
                ui.horizontal(|ui| {
                    ui.colored_label(col, tag);
                    ui.strong(format!("world:{area}"));
                    ui.label(msg);
                });
            }
            for issue in &self.build_zone.closure_issues {
                shown += 1;
                let col = match issue.severity {
                    crate::zone::backend::IssueSeverity::Error => extras::col(colors.error),
                    crate::zone::backend::IssueSeverity::Warn => extras::col(colors.warning),
                };
                ui.horizontal(|ui| {
                    ui.colored_label(col, format!("[{}]", issue.severity.tag()));
                    ui.strong(format!("zone:{}", issue.area));
                    ui.label(&issue.message);
                });
            }
            if shown == 0 {
                ui.colored_label(
                    extras::col(colors.success),
                    "[OK] 0 active errors or warnings across project and open map.",
                );
            }
        });
    }

    fn drawer_port_queue_body(&self, ui: &mut egui::Ui, switch_to_build: &mut bool) {
        let Some(ws) = &self.project.workspace else {
            ui.weak("Open or create a project in Build & Zone to stage ported materials, models, weapons, and maps.");
            return;
        };
        let lines = &self.drawer.ported_cache_lines;
        let ported_dir = ws.root.join(&ws.project.paths.ported);
        ui.horizontal(|ui| {
            ui.strong(format!("{} staged entries in zone_source/ported.csv", lines.len()));
            if ported_dir.is_dir() && ui.small_button("Reveal ported/").clicked() {
                workflow::reveal(&ported_dir);
            }
            if self.workspace != SdkWorkspace::BuildZone && ui.small_button("Remap Techsets…").clicked() {
                *switch_to_build = true;
            }
        });
        ui.add_space(4.0);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if lines.is_empty() {
                ui.weak("No assets ported yet. Select a material, model, or weapon in Library / Weapons and click 'Port to Project'.");
            } else {
                for line in lines {
                    ui.monospace(line);
                }
            }
        });
    }

    fn drawer_zone_diff_body(&self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let mut any = false;
            if let Some(build) = &self.project.last_build {
                any = true;
                ui.strong("Latest Project / Linker Build");
                ui.monospace(build);
                ui.add_space(8.0);
            }
            if let Some(inspect) = &self.build_zone.unlink_report {
                any = true;
                ui.strong("Latest Fastfile Inspection / Unlink");
                ui.monospace(inspect);
                ui.add_space(8.0);
            }
            if let Some(plan) = self.mapview.plan_summary() {
                any = true;
                ui.strong("Active Map Write Plan");
                ui.monospace(plan);
            }
            if !any {
                ui.weak("No zone build or diff run yet. Run Check, Dry-Run, Build, or Inspect Fastfile in Build & Zone.");
            }
        });
    }

    fn drawer_log_body(&self, ui: &mut egui::Ui) {
        let q = self.drawer.log_filter.trim().to_ascii_lowercase();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in crate::log::lines() {
                    if !q.is_empty() && !line.to_ascii_lowercase().contains(&q) {
                        continue;
                    }
                    ui.label(egui::RichText::new(line).monospace().size(12.0));
                }
            });
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
    }

    fn drawer_livelink_body(&mut self, ui: &mut egui::Ui) {
        let connected = self.livelink.is_connected();
        ui.horizontal(|ui| {
            match &self.livelink.state {
                crate::livelink::LinkState::Disconnected => {
                    ui.weak(format!("Disconnected (127.0.0.1:{})", self.livelink.port));
                    if ui.button("Connect").clicked() {
                        match self.livelink.connect() {
                            Ok(()) => {
                                let msg = self.livelink.last_note.clone().unwrap_or_else(|| "Connected".into());
                                self.toast(ToastKind::Ok, msg);
                            }
                            Err(e) => self.toast(ToastKind::Warn, format!("{e:#}")),
                        }
                    }
                }
                crate::livelink::LinkState::Connected { game, map } => {
                    ui.colored_label(
                        extras::col(self.theme.colors.success),
                        format!("[CONNECTED] {game} · {map}"),
                    );
                    if ui.button("Disconnect").clicked() {
                        self.livelink.disconnect();
                    }
                }
            }
            ui.separator();
            ui.add(
                egui::TextEdit::singleline(&mut self.drawer.reload_cmd)
                    .hint_text("map_restart")
                    .desired_width(140.0),
            );
            if ui.add_enabled(connected, egui::Button::new("Send Reload")).clicked() {
                let cmd = crate::livelink::LinkCommand::Reload {
                    command: self.drawer.reload_cmd.trim().to_string(),
                };
                if let Err(e) = self.livelink.send(&cmd) {
                    self.toast(ToastKind::Error, format!("{e:#}"));
                }
            }
            if ui
                .add_enabled(connected && self.mapview.active, egui::Button::new("Sync Camera"))
                .clicked()
            {
                let pos = self.mapview.camera_pos();
                let (yaw_deg, pitch_deg) = self.mapview.camera_yaw_pitch_deg();
                let cmd = crate::livelink::LinkCommand::CameraSync {
                    pos: [pos.x, pos.y, pos.z],
                    yaw_deg,
                    pitch_deg,
                    fov_deg: 65.0,
                };
                if let Err(e) = self.livelink.send(&cmd) {
                    self.toast(ToastKind::Error, format!("{e:#}"));
                }
            }
        });
        if let Some(note) = &self.livelink.last_note {
            ui.add_space(4.0);
            ui.monospace(note);
        }
    }

    fn refresh_ported_manifest_cache(&mut self) {
        let cur_root = self.project.workspace.as_ref().map(|ws| ws.root.clone());
        let stale = self.drawer.ported_cache_root != cur_root
            || self.drawer.ported_cache_at.is_none_or(|t| t.elapsed().as_secs_f32() >= 1.5);
        if !stale {
            return;
        }
        self.drawer.ported_cache_root = cur_root;
        self.drawer.ported_cache_at = Some(std::time::Instant::now());
        self.drawer.ported_cache_lines = self.ported_manifest_lines();
    }

    pub(super) fn ported_manifest_lines(&self) -> Vec<String> {
        let Some(ws) = &self.project.workspace else {
            return Vec::new();
        };
        let csv = ws.root.join(&ws.project.paths.zone_source).join("ported.csv");
        std::fs::read_to_string(csv)
            .map(|t| {
                t.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty() && !l.starts_with("//") && !l.starts_with('#'))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }
}
