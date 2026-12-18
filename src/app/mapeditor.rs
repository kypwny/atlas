//! Phase 2 CoDOL-first Map Editor workspace UI.
//!
//! Splits editor chrome (Scene Outliner, Layer Visibility, Tool Palette, Numeric Transform Inspector,
//! Pre-save Validation, Write-Plan Diff, and `.map` Export) out of [`super::mapview`] so the 3D
//! viewport module stays focused on rendering, raycast picking, and gizmo interaction.
//!
//! Follows `docs/ui-guidelines.md`: 4px grid, `fixed_panel_ui` for resizable panels, zero hardcoded
//! RGB colours (theme tokens only), monospace strictly for coordinates/paths/diffs, and one
//! `checkpoint()` per edit gesture.

use super::extras;
use super::mapview::{InspectorAction, MapView, TransformMode};
use crate::theme::Icon;
use crate::zone::backend::IssueSeverity;
use crate::zone::mapscene::{self, Object};
use crate::zone::mapsrc;
use eframe::egui;

/// Outliner category filter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum OutlinerFilter {
    #[default]
    All,
    Statics,
    Entities,
    Brushes,
}

impl OutlinerFilter {
    pub(super) const ALL: [(OutlinerFilter, &'static str); 4] = [
        (OutlinerFilter::All, "All"),
        (OutlinerFilter::Statics, "Static"),
        (OutlinerFilter::Entities, "Entities"),
        (OutlinerFilter::Brushes, "Brushes"),
    ];
}

/// UI state owned by the Map Editor panels (persisted across frames while a map is open).
#[derive(Default)]
pub(super) struct EditorState {
    pub(super) outliner_open: bool,
    pub(super) inspector_open: bool,
    pub(super) filter: OutlinerFilter,
    pub(super) search: String,
    pub(super) max_rows: usize,
    /// True while a numeric DragValue transform gesture is active (so we checkpoint once).
    transform_dragging: bool,
    /// Cached write-plan summary shown after clicking "Plan".
    pub(super) plan_summary: Option<String>,
    /// Viewport volume visibility filters (clips, triggers, spawns, pathnodes).
    pub(super) volume_filters: crate::zone::spatial::VolumeFilters,
    /// Non-destructive kinematic trigger stepper preview.
    pub(super) trigger_preview: crate::zone::spatial::TriggerPreview,
    /// Spatial audio emitter preview controller.
    pub(super) audio_preview: crate::audio_spatial::SpatialAudioPreview,
    /// Interactive A* pathnode test state.
    pub(super) nav_start: Option<usize>,
    pub(super) nav_goal: Option<usize>,
    pub(super) nav_summary: Option<String>,
    /// Show Rapier collision wireframe debug overlay in 3D viewport.
    pub(super) show_collision_debug: bool,
    /// Mesh/model painter settings.
    pub(super) scatter: crate::zone::scatter::ScatterSettings,
    /// Cached CSG / colltree rebuild summary.
    pub(super) csg_summary: Option<String>,
    /// True once auto-open defaults have been applied for the current editable map.
    initialized: bool,
}

impl EditorState {
    pub(super) fn reset_for_map(&mut self, editable: bool) {
        self.outliner_open = editable;
        self.inspector_open = editable;
        self.filter = OutlinerFilter::All;
        self.search.clear();
        self.max_rows = 200;
        self.transform_dragging = false;
        self.plan_summary = None;
        self.volume_filters = Default::default();
        self.trigger_preview = Default::default();
        self.audio_preview = Default::default();
        self.nav_start = None;
        self.nav_goal = None;
        self.nav_summary = None;
        self.show_collision_debug = false;
        self.scatter = Default::default();
        self.csg_summary = None;
        self.initialized = true;
    }

    pub(super) fn ensure_initialized(&mut self, editable: bool) {
        if !self.initialized {
            self.reset_for_map(editable);
        }
    }
}

/// One row shown in the Scene Outliner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OutlinerRow {
    pub(super) object: Object,
    pub(super) label: String,
    pub(super) detail: String,
}

/// Builds the filtered list of outliner rows from `source`.
pub(super) fn build_outliner_rows(
    source: &mapsrc::MapSource,
    filter: OutlinerFilter,
    query: &str,
    limit: usize,
) -> (Vec<OutlinerRow>, usize) {
    let q = query.trim().to_ascii_lowercase();
    let matches = |label: &str, detail: &str| {
        q.is_empty()
            || label.to_ascii_lowercase().contains(&q)
            || detail.to_ascii_lowercase().contains(&q)
    };

    let mut rows = Vec::new();
    let mut total = 0usize;

    if matches!(filter, OutlinerFilter::All | OutlinerFilter::Statics) {
        for (i, m) in source.models.iter().enumerate() {
            let label = m.name.clone();
            let detail = format!("#{i}  {:.0} {:.0} {:.0}", m.origin[0], m.origin[1], m.origin[2]);
            if matches(&label, &detail) {
                total += 1;
                if rows.len() < limit {
                    rows.push(OutlinerRow { object: Object::Static(i), label, detail });
                }
            }
        }
    }

    if matches!(filter, OutlinerFilter::All | OutlinerFilter::Entities) {
        for (i, e) in source.entities.iter().enumerate() {
            let class = e.get("classname").unwrap_or("?");
            let tname = e.get("targetname").unwrap_or("");
            let label = if tname.is_empty() {
                class.to_string()
            } else {
                format!("{class} ({tname})")
            };
            let detail = format!("#{i}");
            if matches(&label, &detail) {
                total += 1;
                if rows.len() < limit {
                    rows.push(OutlinerRow { object: Object::Entity(i), label, detail });
                }
            }
        }
    }

    if matches!(filter, OutlinerFilter::All | OutlinerFilter::Brushes) {
        for (i, b) in source.world.iter().enumerate() {
            let label = format!("world brush #{i}");
            let detail = format!("{} sides · 0x{:x}", b.sides.len(), b.contents);
            if matches(&label, &detail) {
                total += 1;
                if rows.len() < limit {
                    rows.push(OutlinerRow {
                        object: Object::Brush { model: 0, brush: i },
                        label,
                        detail,
                    });
                }
            }
        }
        for (sub_id, brushes) in &source.submodels {
            for (i, b) in brushes.iter().enumerate() {
                let label = format!("*{sub_id} brush #{i}");
                let detail = format!("{} sides · 0x{:x}", b.sides.len(), b.contents);
                if matches(&label, &detail) {
                    total += 1;
                    if rows.len() < limit {
                        rows.push(OutlinerRow {
                            object: Object::Brush { model: *sub_id, brush: i },
                            label,
                            detail,
                        });
                    }
                }
            }
        }
    }

    (rows, total)
}

/// Parses a `"x y z"` entity origin string.
pub(super) fn parse_vec3(text: &str) -> Option<[f64; 3]> {
    let mut it = text.split_whitespace().filter_map(|p| p.parse::<f64>().ok());
    let v = [it.next()?, it.next()?, it.next()?];
    v.iter().all(|x| x.is_finite()).then_some(v)
}

/// Formats a `mapwrite::Plan` into a concise multi-line summary for the Inspector.
pub(super) fn format_plan_summary(plan: &crate::zone::mapwrite::Plan) -> String {
    let mut out = format!(
        "models: {} · collision: {} · entities: {} · world: {}",
        plan.models_changed,
        plan.collision_changed,
        if plan.entities_changed { "changed" } else { "unchanged" },
        if plan.world_changed { "changed" } else { "unchanged" },
    );
    for note in &plan.notes {
        out.push_str(&format!("\n  • {note}"));
    }
    out
}

/// Renders the left-hand Scene Outliner & Layers panel when an editable map is open.
pub(super) fn outliner_ui(mv: &mut MapView, ui: &mut egui::Ui) -> Option<InspectorAction> {
    if mv.doc.is_none() || !mv.editor.outliner_open {
        return None;
    }
    let mut focus_obj: Option<Object> = None;
    let action = None;

    egui::Panel::left("map_edit_outliner")
        .resizable(true)
        .default_size(280.0)
        .min_size(220.0)
        .show(ui, |ui| {
            super::fixed_panel_ui(ui, |ui| {
                let colors = mv.colors.clone();
                let icons = mv.icons.clone();

                // Header
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("OUTLINER")
                            .small()
                            .strong()
                            .color(ui.visuals().weak_text_color()),
                    );
                    if let Some(doc) = mv.doc.as_ref() {
                        let s = doc.source();
                        let brushes = s.world.len() + s.submodels.iter().map(|(_, b)| b.len()).sum::<usize>();
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.weak(format!("{}s · {}e · {}b", s.models.len(), s.entities.len(), brushes));
                        });
                    }
                });
                ui.add_space(4.0);

                // Search bar
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut mv.editor.search)
                            .hint_text("Filter objects…")
                            .desired_width(ui.available_width() - 28.0),
                    );
                    if !mv.editor.search.is_empty() && ui.small_button("×").on_hover_text("Clear filter").clicked() {
                        mv.editor.search.clear();
                    }
                });
                ui.add_space(4.0);

                // Category chips
                ui.horizontal_wrapped(|ui| {
                    for (cat, label) in OutlinerFilter::ALL {
                        ui.selectable_value(&mut mv.editor.filter, cat, label);
                    }
                });
                ui.add_space(4.0);
                ui.separator();

                // Filtered list
                let (rows, total) = {
                    let source = mv.doc.as_ref().unwrap().source();
                    build_outliner_rows(source, mv.editor.filter, &mv.editor.search, mv.editor.max_rows.max(50))
                };

                let layers_reserve = 180.0_f32.min(ui.available_height() * 0.35);
                let list_h = (ui.available_height() - layers_reserve).max(100.0);

                egui::ScrollArea::vertical()
                    .id_salt("map_outliner_scroll")
                    .auto_shrink([false, false])
                    .max_height(list_h)
                    .show(ui, |ui| {
                        if rows.is_empty() {
                            ui.add_space(8.0);
                            ui.weak("No matching objects.");
                        }
                        for row in &rows {
                            let selected = mv.selection == Some(row.object);
                            let tag = match row.object {
                                Object::Static(_) => "M",
                                Object::Entity(_) => "E",
                                Object::Brush { .. } => "B",
                            };
                            let text = format!("[{tag}] {}", row.label);
                            let resp = ui.selectable_label(selected, text);
                            if resp.clicked() {
                                mv.selection = Some(row.object);
                                mv.key_choice = None;
                            }
                            if resp.double_clicked() {
                                mv.selection = Some(row.object);
                                mv.key_choice = None;
                                focus_obj = Some(row.object);
                            }
                            if !row.detail.is_empty() {
                                resp.on_hover_text(format!("{} (double-click to focus)", row.detail));
                            }
                        }
                        if total > rows.len() {
                            ui.add_space(4.0);
                            if ui.small_button(format!("Show more ({}/{total})", rows.len())).clicked() {
                                mv.editor.max_rows = mv.editor.max_rows.max(50) + 200;
                            }
                        }
                    });

                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);

                // Layers visibility section
                ui.label(
                    egui::RichText::new("LAYERS")
                        .small()
                        .strong()
                        .color(ui.visuals().weak_text_color()),
                );
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .id_salt("map_layers_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for info in &mv.layers {
                            if let Some(on) = mv.visible.get_mut(info.surface) {
                                ui.horizontal(|ui| {
                                    ui.checkbox(on, info.name);
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        ui.label(
                                            egui::RichText::new(format!("{}", info.triangles))
                                                .monospace()
                                                .small()
                                                .color(extras::col(colors.weak_text)),
                                        );
                                    });
                                });
                            }
                        }
                        if mv.layers.is_empty() {
                            ui.weak("No editor layers.");
                        }
                        let _ = icons;
                    });
            });
        });

    if let Some(obj) = focus_obj {
        mv.focus_object(obj);
    }
    action
}

/// Renders the compact editor tool palette strip above the viewport when an editable map is open.
pub(super) fn tool_palette_strip(mv: &mut MapView, ui: &mut egui::Ui) {
    if mv.doc.is_none() {
        return;
    }
    let icons = mv.icons.clone();
    let colors = mv.colors.clone();
    let bg = extras::col(colors.panel_fill).gamma_multiply(0.92);
    let border = ui.visuals().widgets.noninteractive.bg_stroke.color.gamma_multiply(0.5);

    egui::Frame::new()
        .fill(bg)
        .stroke(egui::Stroke::new(1.0, border))
        .corner_radius(4)
        .inner_margin(egui::Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                // Panel toggles
                ui.toggle_value(&mut mv.editor.outliner_open, "Outliner")
                    .on_hover_text("Toggle Scene Outliner & Layers panel");
                ui.toggle_value(&mut mv.editor.inspector_open, "Inspector")
                    .on_hover_text("Toggle Object Inspector panel");
                ui.separator();

                // Transform modes
                for (mode, label) in TransformMode::ALL {
                    let enabled = mode == TransformMode::Move || matches!(mv.selection, Some(Object::Static(_)));
                    let icon = match mode {
                        TransformMode::Move => Icon::Move,
                        TransformMode::Rotate => Icon::Rotate,
                        TransformMode::Scale => Icon::Scale,
                    };
                    ui.add_enabled_ui(enabled, |ui| {
                        ui.selectable_value(&mut mv.mode, mode, extras::icon_label_text(icon, label, &icons));
                    });
                }
                ui.separator();

                // Snap control
                ui.label("Snap");
                ui.add(egui::DragValue::new(&mut mv.grid).range(0.0..=1024.0).speed(1.0).suffix(" u"));
                ui.weak("Shift: free");

                if let Some(sel) = mv.selection {
                    ui.separator();
                    if ui.button("Focus").on_hover_text("Frame camera on selected object").clicked() {
                        mv.focus_object(sel);
                    }
                }

                // Dirty state pill on the right
                if let Some(doc) = mv.doc.as_ref() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if doc.read_only() {
                            ui.label(egui::RichText::new("[read-only]").small().color(extras::col(colors.weak_text)));
                        } else if doc.is_dirty() {
                            ui.label(egui::RichText::new("[modified]").small().color(extras::col(colors.warning)));
                        } else {
                            ui.label(egui::RichText::new("[clean]").small().color(extras::col(colors.success)));
                        }
                    });
                }
            });
        });
}

/// Renders the right-hand Map Editor Inspector panel with numeric transforms, entity keys,
/// pre-save validation, write-plan diff preview, and zone/map export actions.
pub(super) fn inspector_ui(mv: &mut MapView, ui: &mut egui::Ui) -> Option<InspectorAction> {
    mv.doc.as_ref()?;
    if !mv.editor.inspector_open {
        return None;
    }

    let icons = mv.icons.clone();
    let colors = mv.colors.clone();
    let mut action = None;
    let mut focus_selected = false;

    // Deferred numeric transform edits (applied after releasing the immutable borrow on `doc`).
    let mut pending_static_origin: Option<(usize, [f64; 3], bool)> = None;
    let mut pending_static_angles: Option<(usize, [f64; 3], bool)> = None;
    let mut pending_static_scale: Option<(usize, f64, bool)> = None;
    let mut pending_entity_origin: Option<(usize, [f64; 3], bool)> = None;

    egui::Panel::right("map_edit_inspector")
        .resizable(true)
        .default_size(320.0)
        .min_size(260.0)
        .show(ui, |ui| {
            super::fixed_panel_ui(ui, |ui| {
                let (dirty, can_undo, can_redo, read_only) = mv
                    .doc
                    .as_ref()
                    .map_or((false, false, false, false), |d| (d.is_dirty(), d.can_undo(), d.can_redo(), d.read_only()));

                // Header
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("MAP INSPECTOR")
                            .small()
                            .strong()
                            .color(ui.visuals().weak_text_color()),
                    );
                    if read_only {
                        ui.label(egui::RichText::new("read-only").small().color(extras::col(colors.weak_text)));
                    } else if dirty {
                        ui.label(egui::RichText::new("modified").small().color(extras::col(colors.warning)));
                    }
                });
                ui.add_space(4.0);

                // Primary action row
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(can_undo, egui::Button::new(extras::icon_label_text(Icon::Undo, "Undo", &icons)))
                        .on_hover_text("Ctrl+Z")
                        .clicked()
                    {
                        action = Some(InspectorAction::Undo);
                    }
                    if ui
                        .add_enabled(can_redo, egui::Button::new(extras::icon_label_text(Icon::Redo, "Redo", &icons)))
                        .on_hover_text("Ctrl+Y")
                        .clicked()
                    {
                        action = Some(InspectorAction::Redo);
                    }
                    if ui
                        .button("Check")
                        .on_hover_text("Validate entities, submodel references, static models and brushes")
                        .clicked()
                    {
                        action = Some(InspectorAction::Validate);
                    }
                    if ui
                        .add_enabled(!read_only, egui::Button::new("Plan"))
                        .on_hover_text("Preview what saving to a zone would modify without writing")
                        .clicked()
                    {
                        action = Some(InspectorAction::Plan);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(!read_only, egui::Button::new(extras::icon_label_text(Icon::Save, "Save zone…", &icons)))
                        .on_hover_text(if read_only {
                            "This zone holds only a type-42 addon map-entities record; writing is not supported yet"
                        } else {
                            "Write the edited zone (unsigned) and re-read it as the new baseline"
                        })
                        .clicked()
                    {
                        action = Some(InspectorAction::Save);
                    }
                    if ui
                        .button("Export .map…")
                        .on_hover_text("Export the working map source as a Radiant-style .map file")
                        .clicked()
                    {
                        action = Some(InspectorAction::ExportMap);
                    }
                });

                if read_only {
                    ui.add_space(4.0);
                    ui.weak("Read-only: type-42 addon map-entities record (no collision map).");
                }

                // Inline validation report
                if let Some(report) = &mv.validation {
                    ui.add_space(4.0);
                    let (errs, warns) = (report.errors(), report.warnings());
                    let color = if errs > 0 {
                        extras::col(colors.error)
                    } else if warns > 0 {
                        extras::col(colors.warning)
                    } else {
                        extras::col(colors.success)
                    };
                    if errs == 0 && warns == 0 {
                        ui.colored_label(color, "[OK] Check passed: no issues found.");
                    } else {
                        egui::CollapsingHeader::new(
                            egui::RichText::new(format!("Validation: {errs} error(s), {warns} warning(s)")).color(color),
                        )
                        .default_open(true)
                        .show(ui, |ui| {
                            for issue in &report.issues {
                                let ic = match issue.severity {
                                    IssueSeverity::Error => extras::col(colors.error),
                                    IssueSeverity::Warn => extras::col(colors.warning),
                                };
                                ui.horizontal_wrapped(|ui| {
                                    ui.colored_label(ic, format!("[{}]", issue.severity.tag()));
                                    ui.strong(&issue.area);
                                    ui.label(&issue.message);
                                });
                            }
                        });
                    }
                }

                // Cached write-plan preview
                if let Some(plan) = &mv.editor.plan_summary {
                    ui.add_space(4.0);
                    egui::CollapsingHeader::new("Write Plan")
                        .default_open(true)
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new(plan).monospace().small());
                        });
                }

                // Tier 1 & 2: Volume filters, target wiring, AI pathnode A* test, trigger stepper, spatial audio preview
                egui::CollapsingHeader::new("Simulation & Spatial Tools")
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new("Visibility filters").small().strong());
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(&mut mv.editor.volume_filters.show_player_clip, "Player clip");
                            ui.checkbox(&mut mv.editor.volume_filters.show_bullet_clip, "Bullet clip");
                            ui.checkbox(&mut mv.editor.volume_filters.show_ai_clip, "AI clip");
                            ui.checkbox(&mut mv.editor.volume_filters.show_death_trigger, "Death");
                            ui.checkbox(&mut mv.editor.volume_filters.show_triggers, "Triggers");
                            ui.checkbox(&mut mv.editor.volume_filters.show_spawns, "Spawns");
                            ui.checkbox(&mut mv.editor.volume_filters.show_pathnodes, "Pathnodes");
                            ui.checkbox(&mut mv.editor.show_collision_debug, "Collision wireframe");
                        });
                        if mv.editor.show_collision_debug && mv.ensure_collision().is_some() {}

                        ui.separator();
                        ui.label(egui::RichText::new("Spatial Audio Preview").small().strong());
                        ui.horizontal(|ui| {
                            let toggled = ui.checkbox(&mut mv.editor.audio_preview.enabled, "Enable").changed();
                            if toggled && mv.editor.audio_preview.enabled && mv.editor.audio_preview.emitters.is_empty() {
                                if let Some(doc) = mv.doc.as_ref() {
                                    mv.editor.audio_preview.load_from_map(doc.source());
                                }
                            }
                            if ui.small_button("Scan emitters").clicked() {
                                if let Some(doc) = mv.doc.as_ref() {
                                    mv.editor.audio_preview.load_from_map(doc.source());
                                }
                            }
                        });
                        if mv.editor.audio_preview.enabled {
                            let cam_pos = mv.camera_pos();
                            let audible = mv.editor.audio_preview.audible(cam_pos);
                            ui.weak(format!("{} emitter(s), {} audible", mv.editor.audio_preview.emitters.len(), audible.len()));
                            for (_, alias, gain) in audible.into_iter().take(4) {
                                ui.monospace(format!("{alias}: {:.0}%", gain * 100.0));
                            }
                        }

                        if let Some(doc) = mv.doc.as_ref() {
                            let source = doc.source();
                            // Target <-> targetname wiring for selected entity
                            if let Some(Object::Entity(ent_idx)) = mv.selection {
                                let wiring = crate::zone::spatial::TargetWiring::build(&source.entities);
                                let linked = wiring.linked_to(ent_idx);
                                if !linked.is_empty() {
                                    ui.separator();
                                    ui.label(egui::RichText::new(format!("Wired entities ({})", linked.len())).small().strong());
                                    for li in linked.into_iter().take(8) {
                                        let cls = source.entities.get(li).and_then(|e| e.get("classname")).unwrap_or("?");
                                        ui.monospace(format!("#{li} {cls}"));
                                    }
                                }
                                let is_trigger = source.entities.get(ent_idx).is_some_and(|e| {
                                    matches!(
                                        crate::zone::spatial::classify_entity(e),
                                        crate::zone::spatial::VolumeKind::Trigger | crate::zone::spatial::VolumeKind::DeathTrigger
                                    )
                                });
                                if is_trigger {
                                    ui.separator();
                                    ui.label(egui::RichText::new("Kinematic Trigger Stepper").small().strong());
                                    ui.horizontal(|ui| {
                                        if ui.small_button("Test Trigger").clicked() {
                                            mv.editor.trigger_preview = crate::zone::spatial::TriggerPreview::start(source, ent_idx);
                                        }
                                        if ui.small_button(if mv.editor.trigger_preview.playing { "Pause" } else { "Play" }).clicked() {
                                            mv.editor.trigger_preview.playing = !mv.editor.trigger_preview.playing;
                                        }
                                        if ui.small_button("Reset").clicked() {
                                            mv.editor.trigger_preview.reset();
                                        }
                                    });
                                    if mv.editor.trigger_preview.trigger_index == Some(ent_idx) {
                                        let dt = ui.input(|i| i.stable_dt).min(0.1);
                                        mv.editor.trigger_preview.step(dt);
                                        if mv.editor.trigger_preview.playing {
                                            ui.ctx().request_repaint();
                                        }
                                        ui.monospace(format!(
                                            "t={:.2}/{:.2}s ({} mover(s), {} sfx, {} fx)",
                                            mv.editor.trigger_preview.elapsed,
                                            mv.editor.trigger_preview.duration,
                                            mv.editor.trigger_preview.targets.len(),
                                            mv.editor.trigger_preview.fired_sounds.len(),
                                            mv.editor.trigger_preview.fired_fx.len()
                                        ));
                                    }
                                }
                            }

                            // AI Pathnode graph & A* test
                            ui.separator();
                            ui.label(egui::RichText::new("Pathnode Graph & A*").small().strong());
                            if ui.small_button("Analyze & test path").clicked() {
                                let g = crate::zone::spatial::NavGraph::from_entities(&source.entities, 256.0);
                                let islands = g.connected_components();
                                let mut summary = format!("{} node(s), {} island(s)", g.nodes.len(), islands.len());
                                if g.nodes.len() >= 2 {
                                    let s = mv.editor.nav_start.unwrap_or(0).min(g.nodes.len() - 1);
                                    let e = mv.editor.nav_goal.unwrap_or(g.nodes.len() - 1).min(g.nodes.len() - 1);
                                    match g.a_star(s, e) {
                                        Some((path, dist)) => summary.push_str(&format!("\nA* {s}->{e}: {} hops, {dist:.0} u", path.len().saturating_sub(1))),
                                        None => summary.push_str(&format!("\nA* {s}->{e}: unreachable")),
                                    }
                                }
                                mv.editor.nav_summary = Some(summary);
                            }
                            if let Some(summary) = &mv.editor.nav_summary {
                                ui.label(egui::RichText::new(summary).monospace().small());
                            }

                            // CSG / Collision Tree check
                            ui.separator();
                            ui.label(egui::RichText::new("CSG & ClipTree").small().strong());
                            if ui.small_button("Check ClipTree rebuild").clicked() {
                                let (tree, missed) = crate::zone::csg::rebuild_and_check_colltree(&source.world, 4);
                                mv.editor.csg_summary = Some(format!(
                                    "{} brush(es) -> {} tree node(s), {} missed",
                                    source.world.len(),
                                    tree.nodes.len(),
                                    missed.len()
                                ));
                            }
                            if let Some(summary) = &mv.editor.csg_summary {
                                ui.label(egui::RichText::new(summary).monospace().small());
                            }
                        }
                    });

                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);

                egui::ScrollArea::vertical()
                    .id_salt("map_inspector_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let Some(object) = mv.selection else {
                            if let Some(doc) = mv.doc.as_ref() {
                                let source = doc.source();
                                let brushes = source.world.len() + source.submodels.iter().map(|(_, b)| b.len()).sum::<usize>();
                                ui.weak(format!(
                                    "{} entities · {} static models · {brushes} brushes",
                                    source.entities.len(),
                                    source.models.len()
                                ));
                            }
                            ui.add_space(4.0);
                            ui.weak("Select an object in the Outliner or click it in the 3D view.");
                            ui.add_space(8.0);
                            if ui
                                .button(extras::icon_label_text(Icon::Add, "Add entity here", &icons))
                                .on_hover_text("Create a script_origin at the camera target")
                                .clicked()
                            {
                                action = Some(InspectorAction::AddEntity);
                            }
                            if let Some(message) = &mv.message {
                                ui.add_space(8.0);
                                ui.separator();
                                ui.label(egui::RichText::new(message).monospace().small());
                            }
                            return;
                        };

                        let Some((title, rows, keys)) = mv.selection_rows(object) else {
                            mv.selection = None;
                            return;
                        };

                        ui.horizontal(|ui| {
                            ui.strong(title);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("Focus").on_hover_text("Frame camera on selection").clicked() {
                                    focus_selected = true;
                                }
                            });
                        });
                        ui.add_space(4.0);

                        match object {
                            Object::Static(index) => {
                                let Some(model) = mv.doc.as_ref().and_then(|d| d.source().models.get(index)).cloned() else {
                                    return;
                                };
                                let mut origin = model.origin;
                                let mut angles = mapsrc::axis_to_angles(&model.axis);
                                let mut scale = model.scale;
                                let mut any_started = false;
                                let mut origin_changed = false;
                                let mut angles_changed = false;
                                let mut scale_changed = false;

                                ui.label(egui::RichText::new(&model.name).monospace());
                                if ui.small_button("Drop to ground").on_hover_text("Drop this static model onto map collision using Rapier physics (one undo step)").clicked() {
                                    action = Some(InspectorAction::DropToGround);
                                }
                                ui.add_space(4.0);

                                egui::Grid::new("map_static_transform")
                                    .num_columns(2)
                                    .spacing([8.0, 4.0])
                                    .show(ui, |ui| {
                                        ui.weak("Origin");
                                        ui.horizontal(|ui| {
                                            for (axis, suffix) in ["X", "Y", "Z"].into_iter().enumerate() {
                                                let r = ui.add(
                                                    egui::DragValue::new(&mut origin[axis])
                                                        .speed(1.0)
                                                        .prefix(format!("{suffix} "))
                                                        .suffix(" u"),
                                                );
                                                any_started |= r.drag_started();
                                                origin_changed |= r.changed();
                                            }
                                        });
                                        ui.end_row();

                                        ui.weak("Angles");
                                        ui.horizontal(|ui| {
                                            for (axis, suffix) in ["P", "Y", "R"].into_iter().enumerate() {
                                                let r = ui.add(
                                                    egui::DragValue::new(&mut angles[axis])
                                                        .speed(0.5)
                                                        .prefix(format!("{suffix} "))
                                                        .suffix("°"),
                                                );
                                                any_started |= r.drag_started();
                                                angles_changed |= r.changed();
                                            }
                                        });
                                        ui.end_row();

                                        ui.weak("Scale");
                                        let r = ui.add(
                                            egui::DragValue::new(&mut scale)
                                                .range(0.01..=1000.0)
                                                .speed(0.01)
                                                .suffix("×"),
                                        );
                                        any_started |= r.drag_started();
                                        scale_changed |= r.changed();
                                        ui.end_row();
                                    });

                                let need_checkpoint = any_started || (!mv.editor.transform_dragging && (origin_changed || angles_changed || scale_changed));
                                if any_started {
                                    mv.editor.transform_dragging = true;
                                }
                                if !ui.input(|i| i.pointer.any_down()) {
                                    mv.editor.transform_dragging = false;
                                }
                                if origin_changed {
                                    pending_static_origin = Some((index, origin, need_checkpoint));
                                }
                                if angles_changed {
                                    pending_static_angles = Some((index, angles, need_checkpoint && !origin_changed));
                                }
                                if scale_changed {
                                    pending_static_scale = Some((index, scale, need_checkpoint && !origin_changed && !angles_changed));
                                }

                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    if ui.button(extras::icon_label_text(Icon::Add, "Duplicate (+64 X)", &icons)).clicked() {
                                        action = Some(InspectorAction::Duplicate);
                                    }
                                    if ui.button(extras::icon_label_text(Icon::Delete, "Delete", &icons)).clicked() {
                                        action = Some(InspectorAction::Delete);
                                    }
                                });
                            }
                            Object::Entity(entity) => {
                                // Direct origin DragValues when the entity has an origin key
                                if let Some(origin_str) = mv
                                    .doc
                                    .as_ref()
                                    .and_then(|d| d.source().entities.get(entity))
                                    .and_then(|e| e.get("origin"))
                                    && let Some(mut origin) = parse_vec3(origin_str)
                                {
                                    let mut any_started = false;
                                    let mut changed = false;
                                    ui.horizontal(|ui| {
                                        ui.weak("Origin");
                                        for (axis, suffix) in ["X", "Y", "Z"].into_iter().enumerate() {
                                            let r = ui.add(
                                                egui::DragValue::new(&mut origin[axis])
                                                    .speed(1.0)
                                                    .prefix(format!("{suffix} "))
                                                    .suffix(" u"),
                                            );
                                            any_started |= r.drag_started();
                                            changed |= r.changed();
                                        }
                                    });
                                    let need_cp = any_started || (!mv.editor.transform_dragging && changed);
                                    if any_started {
                                        mv.editor.transform_dragging = true;
                                    }
                                    if !ui.input(|i| i.pointer.any_down()) {
                                        mv.editor.transform_dragging = false;
                                    }
                                    if changed {
                                        pending_entity_origin = Some((entity, origin, need_cp));
                                    }
                                    ui.add_space(4.0);
                                }

                                egui::Grid::new("map_selection_grid")
                                    .num_columns(2)
                                    .spacing([8.0, 4.0])
                                    .striped(true)
                                    .show(ui, |ui| {
                                        for (key, value) in &rows {
                                            ui.weak(key);
                                            ui.label(egui::RichText::new(value).monospace());
                                            ui.end_row();
                                        }
                                    });

                                ui.add_space(4.0);
                                ui.separator();
                                ui.add_space(4.0);
                                ui.label("Edit key");
                                let mut choice = mv.key_choice.filter(|i| *i < keys.len());
                                egui::ComboBox::from_id_salt("map_entity_key")
                                    .selected_text(choice.map(|i| keys[i].clone()).unwrap_or_else(|| "key…".to_string()))
                                    .show_ui(ui, |ui| {
                                        for (i, key) in keys.iter().enumerate() {
                                            if ui.selectable_label(choice == Some(i), key).clicked() {
                                                choice = Some(i);
                                                mv.value_buf = mv
                                                    .doc
                                                    .as_ref()
                                                    .and_then(|d| d.source().entities.get(entity))
                                                    .and_then(|e| e.keys.get(i))
                                                    .map(|(_, v)| v.clone())
                                                    .unwrap_or_default();
                                            }
                                        }
                                    });
                                mv.key_choice = choice;
                                ui.horizontal(|ui| {
                                    ui.add(egui::TextEdit::singleline(&mut mv.value_buf).desired_width(140.0));
                                    if ui.button("Apply").clicked()
                                        && let Some(i) = mv.key_choice
                                    {
                                        action = Some(InspectorAction::SetKey(entity, i, mv.value_buf.clone()));
                                    }
                                    if ui.button("Remove").clicked()
                                        && let Some(i) = mv.key_choice
                                    {
                                        action = Some(InspectorAction::RemoveKey(entity, i));
                                        mv.key_choice = None;
                                    }
                                });
                                ui.horizontal(|ui| {
                                    ui.add(egui::TextEdit::singleline(&mut mv.new_key).hint_text("key").desired_width(88.0));
                                    ui.add(egui::TextEdit::singleline(&mut mv.new_value).hint_text("value").desired_width(112.0));
                                    if ui.button("Add").clicked() {
                                        action = Some(InspectorAction::AddKey(mv.new_key.clone(), mv.new_value.clone()));
                                    }
                                });
                                ui.add_space(4.0);
                                if ui.button(extras::icon_label_text(Icon::Delete, "Delete entity", &icons)).clicked() {
                                    action = Some(InspectorAction::Delete);
                                }
                            }
                            Object::Brush { .. } => {
                                egui::Grid::new("map_brush_grid")
                                    .num_columns(2)
                                    .spacing([8.0, 4.0])
                                    .striped(true)
                                    .show(ui, |ui| {
                                        for (key, value) in &rows {
                                            ui.weak(key);
                                            ui.label(egui::RichText::new(value).monospace());
                                            ui.end_row();
                                        }
                                    });
                                ui.add_space(4.0);
                                ui.weak("Brush shape editing arrives in Phase 4; move static models and entities here.");
                            }
                        }

                        if let Some(message) = &mv.message {
                            ui.add_space(8.0);
                            ui.separator();
                            ui.label(egui::RichText::new(message).monospace().small());
                        }
                    });
            });
        });

    if focus_selected && let Some(obj) = mv.selection {
        mv.focus_object(obj);
    }

    if let Some((idx, origin, cp)) = pending_static_origin {
        if cp && let Some(doc) = mv.doc.as_mut() {
            doc.checkpoint();
        }
        mv.apply_origin(Object::Static(idx), origin);
    }
    if let Some((idx, angles, cp)) = pending_static_angles {
        if cp && let Some(doc) = mv.doc.as_mut() {
            doc.checkpoint();
        }
        if let Some(doc) = mv.doc.as_mut()
            && let Some(m) = doc.source_mut().models.get_mut(idx)
        {
            m.angles = angles;
            m.axis = mapsrc::angles_to_axis(&angles);
        }
        mv.preview_static(idx);
    }
    if let Some((idx, scale, cp)) = pending_static_scale {
        if cp && let Some(doc) = mv.doc.as_mut() {
            doc.checkpoint();
        }
        mv.apply_scale(Object::Static(idx), scale);
    }
    if let Some((idx, origin, cp)) = pending_entity_origin {
        if cp && let Some(doc) = mv.doc.as_mut() {
            doc.checkpoint();
        }
        mv.apply_origin(Object::Entity(idx), origin);
    }

    let _ = mapscene::object_bounds; // keep import clear for future bounds readout
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zone::mapsrc::{Brush, Entity, MapSource, Side, StaticModel, NO_ID};

    fn sample_source() -> MapSource {
        let side = |n: [f64; 3], d: f64| Side { normal: n, dist: d, material: "caulk".into() };
        MapSource {
            models: vec![
                StaticModel {
                    name: "prop_barrel_red".into(),
                    origin: [10.0, 20.0, 30.0],
                    axis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                    angles: [0.0, 0.0, 0.0],
                    scale: 1.0,
                },
                StaticModel {
                    name: "prop_crate_wood".into(),
                    origin: [100.0, 0.0, 0.0],
                    axis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                    angles: [0.0, 0.0, 0.0],
                    scale: 1.0,
                },
            ],
            entities: vec![
                Entity { keys: vec![("classname".into(), "worldspawn".into())] },
                Entity {
                    keys: vec![
                        ("classname".into(), "script_origin".into()),
                        ("targetname".into(), "fx_anchor".into()),
                        ("origin".into(), "1 2 3".into()),
                    ],
                },
            ],
            world: vec![Brush {
                sides: vec![
                    side([1.0, 0.0, 0.0], 16.0),
                    side([-1.0, 0.0, 0.0], 16.0),
                    side([0.0, 1.0, 0.0], 16.0),
                    side([0.0, -1.0, 0.0], 16.0),
                ],
                contents: 1,
                id: NO_ID,
            }],
            submodels: vec![],
            collision: true,
            ..Default::default()
        }
    }

    #[test]
    fn outliner_filters_by_category_and_query() {
        let src = sample_source();
        let (all, total) = build_outliner_rows(&src, OutlinerFilter::All, "", 50);
        assert_eq!(total, 5);
        assert_eq!(all.len(), 5);

        let (statics, st_total) = build_outliner_rows(&src, OutlinerFilter::Statics, "barrel", 50);
        assert_eq!(st_total, 1);
        assert_eq!(statics[0].object, Object::Static(0));

        let (ents, ent_total) = build_outliner_rows(&src, OutlinerFilter::Entities, "fx_anchor", 50);
        assert_eq!(ent_total, 1);
        assert_eq!(ents[0].object, Object::Entity(1));

        let (brushes, br_total) = build_outliner_rows(&src, OutlinerFilter::Brushes, "", 50);
        assert_eq!(br_total, 1);
        assert_eq!(brushes[0].object, Object::Brush { model: 0, brush: 0 });
    }

    #[test]
    fn outliner_respects_row_limit_and_reports_total() {
        let src = sample_source();
        let (rows, total) = build_outliner_rows(&src, OutlinerFilter::All, "", 2);
        assert_eq!(rows.len(), 2);
        assert_eq!(total, 5);
    }

    #[test]
    fn parse_vec3_accepts_finite_triples_only() {
        assert_eq!(parse_vec3("12.5 -4 0"), Some([12.5, -4.0, 0.0]));
        assert_eq!(parse_vec3("1 2"), None);
        assert_eq!(parse_vec3("NaN 0 0"), None);
        assert_eq!(parse_vec3("abc 1 2"), None);
    }
}
