//! State and core lifecycle methods for an Atlas SDK project workspace (`atlas-project.ini`).
//! UI presentation lives in the docked `5. Build & Zone` workspace (`super::buildtab`).

use super::{App, ToastKind, drawer};
use crate::project::{TargetGame, TargetKind, ValidationReport, Workspace};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct ProjectState {
    pub(super) workspace: Option<Workspace>,
    pub(super) report: Option<ValidationReport>,
    pub(super) last_build: Option<String>,
    // "New project" inline form
    pub(super) new_open: bool,
    pub(super) new_name: String,
    pub(super) new_target: TargetGame,
    pub(super) new_dir: Option<PathBuf>,
    pub(super) new_base_game: Option<PathBuf>,
    pub(super) new_stage_dir: Option<PathBuf>,
    // "Add source" inline form
    pub(super) src_id: String,
    pub(super) src_game: String,
    pub(super) src_path: Option<PathBuf>,
    // "Add target" inline form
    pub(super) tgt_name: String,
    pub(super) tgt_kind: TargetKind,
    pub(super) tgt_map: String,
    pub(super) tgt_base_zone: String,
    pub(super) tgt_pack_iwd: bool,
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
        self.refresh_ported_materials();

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
        self.refresh_ported_materials();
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
                    self.drawer.open_tab(drawer::DrawerTab::ZoneDiff);
                    self.toast(ToastKind::Ok, format!("Built {count} target(s)"));
                    crate::log::log(summary);
                }
                Err(e) => {
                    let msg = format!("Build failed: {e:#}");
                    self.project.last_build = Some(msg.clone());
                    self.drawer.open_tab(drawer::DrawerTab::ZoneDiff);
                    self.toast(ToastKind::Error, msg);
                }
            }
        }
    }
}

fn format_build_summary(reports: &[crate::zone::linker::BuildReport]) -> String {
    reports.iter().map(crate::zone::linker::BuildReport::summary).collect::<Vec<_>>().join("\n")
}
