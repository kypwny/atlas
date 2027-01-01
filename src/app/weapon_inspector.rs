//! Right-hand tabbed inspector for the Weapon Workbench & Viewmodel Simulator.
//! Kept separate from [`super::weapontab`] to keep both modules concise and readable.

use super::App;
use super::weapontab::{WeaponInspectorTab, WeaponReport};
use crate::imgexport::{ImageFormat, NormalFix, TexturePackMode};
use crate::export::weapon::WeaponPreset;
use crate::weapon_def::{FieldConfidence, WeaponAttrCategory, WeaponPartRole, WeaponRigOverrides};
use eframe::egui;

pub(super) fn inspector_ui(app: &mut App, ui: &mut egui::Ui) {
    let Some(bundle) = app.weapons.current_bundle().cloned() else {
        rigs_anims_scan_ui(app, ui);
        ui.separator();
        ui.weak("Select a weapon on the left to inspect its rig, attributes, recoil, and porting readiness.");
        return;
    };
    let disp = app
        .weapons
        .catalog
        .as_ref()
        .map(|c| c.display_text(&bundle.display_name).to_string())
        .unwrap_or_default();
    ui.strong(if disp.is_empty() || disp == bundle.name {
        bundle.name.clone()
    } else {
        format!("{} — {disp}", bundle.name)
    });
    ui.weak(format!(
        "{} · {} anims · {} sounds · {} FX · {} attrs",
        bundle.zone,
        bundle.anims.len(),
        bundle.sound_aliases.len(),
        bundle.effects.len(),
        app.weapons.stats.attrs.len(),
    ));
    ui.separator();

    // Tab selector row.
    ui.horizontal_wrapped(|ui| {
        for (tab, label) in WeaponInspectorTab::ALL {
            ui.selectable_value(&mut app.weapons.inspector_tab, tab, label);
        }
    });
    ui.separator();

    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match app.weapons.inspector_tab {
        WeaponInspectorTab::RigAnims => rig_anims_ui(app, ui, &bundle),
        WeaponInspectorTab::CamoStudio => camo_studio_ui(app, ui, &bundle),
        WeaponInspectorTab::Attributes => attributes_ui(app, ui),
        WeaponInspectorTab::PartsBones => parts_bones_ui(app, ui, &bundle),
        WeaponInspectorTab::RecoilSim => recoil_sim_ui(app, ui),
        WeaponInspectorTab::PortExport => port_export_ui(app, ui, &bundle),
    });
}

fn camo_studio_ui(app: &mut App, ui: &mut egui::Ui, bundle: &crate::zone::iw_assets::WeaponBundle) {
    app.weapons.refresh_candidates(&app.models);

    // 1. Retail weapon skin / camo slots (`gunXModel[0..16]` and CoDOL 3.19 `weapon_detail_*` skins).
    ui.strong("Retail Skins & Camos");
    let camos = crate::weapon_camo::resolve_bundle_camos(bundle, &app.weapons.cached_cand_names);
    if camos.is_empty() && bundle.detail_camos.is_empty() {
        ui.weak("No multi-camo gunXModel or detail-map slots declared on this weapon.");
    } else {
        if !bundle.detail_camos.is_empty() {
            let mut pick_detail: Option<Option<crate::zone::iw_assets::WeaponDetailCamo>> = None;
            if ui.selectable_label(app.weapons.active_detail_camo.is_none(), "Base (No Detail Camo)").clicked() {
                pick_detail = Some(None);
            }
            for dc in &bundle.detail_camos {
                let sel = app
                    .weapons
                    .active_detail_camo
                    .as_ref()
                    .is_some_and(|a| a.camo_id == dc.camo_id && a.detail_image == dc.detail_image);
                if ui.selectable_label(sel, &dc.label).clicked() {
                    pick_detail = Some(Some(dc.clone()));
                }
            }
            if let Some(choice) = pick_detail {
                app.weapons.active_detail_camo = choice;
                app.weapons.camo_tex_dirty = true;
            }
        }
        let mut pick_model = None;
        for c in &camos {
            let sel = c
                .model_name
                .as_deref()
                .is_some_and(|m| app.weapons.viewmodel_override.as_deref().is_some_and(|o| o.eq_ignore_ascii_case(m)));
            if ui.selectable_label(sel, &c.label).clicked() {
                pick_model = c.model_name.clone();
            }
        }
        if let Some(m) = pick_model {
            app.weapons.viewmodel_override = Some(m);
            app.weapons.invalidate_rig();
        }
    }
    ui.separator();

    // 2. Live Custom Camo & Animated Shader Previewer.
    ui.strong("Custom Camo Previewer");
    ui.weak("Drop any .png, .tga, .jpg, .bmp, or .iwi texture onto the live 3D viewmodel — no game compile needed.");
    ui.horizontal_wrapped(|ui| {
        if ui.button("Load Camo Texture…").clicked()
            && let Some(p) = rfd::FileDialog::new()
                .set_title("Select custom camo texture")
                .add_filter("Images", &["png", "tga", "jpg", "jpeg", "bmp", "iwi"])
                .pick_file()
        {
            match crate::weapon_camo::load_custom_camo_image(&p) {
                Ok(img) => {
                    app.weapons.custom_camo.path = Some(p);
                    app.weapons.custom_camo.enabled = true;
                    app.weapons.custom_camo_img = Some(img);
                    app.weapons.camo_tex_dirty = true;
                    app.weapons.camo_error = None;
                }
                Err(e) => {
                    app.weapons.camo_error = Some(format!("{e:#}"));
                }
            }
        }
        if app.weapons.custom_camo_img.is_some() && ui.button("Clear").clicked() {
            app.weapons.custom_camo.enabled = false;
            app.weapons.custom_camo.path = None;
            app.weapons.custom_camo_img = None;
            app.weapons.camo_tex_dirty = true;
            app.weapons.camo_error = None;
        }
    });
    if let Some(err) = &app.weapons.camo_error {
        ui.colored_label(crate::app::extras::col(app.theme.colors.error), err);
    }
    if let Some(p) = &app.weapons.custom_camo.path {
        let fname = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string());
        ui.monospace(format!("Loaded: {fname}"));
    }
    let was_enabled = app.weapons.custom_camo.enabled;
    if ui
        .add_enabled(
            app.weapons.custom_camo_img.is_some(),
            egui::Checkbox::new(&mut app.weapons.custom_camo.enabled, "Enable custom camo"),
        )
        .changed()
        && was_enabled != app.weapons.custom_camo.enabled
    {
        app.weapons.camo_tex_dirty = true;
    }

    ui.separator();
    ui.strong("Animation & UV Controls");
    egui::ComboBox::from_id_salt("camo_anim_mode")
        .selected_text(
            crate::weapon_camo::CamoAnimMode::ALL
                .iter()
                .find(|(m, _)| *m == app.weapons.custom_camo.anim_mode)
                .map_or("", |(_, l)| *l),
        )
        .show_ui(ui, |ui| {
            for (mode, label) in crate::weapon_camo::CamoAnimMode::ALL {
                ui.selectable_value(&mut app.weapons.custom_camo.anim_mode, mode, label);
            }
        });
    ui.add(egui::Slider::new(&mut app.weapons.custom_camo.uv_scale, 0.25..=8.0).text("UV Scale"));
    ui.horizontal(|ui| {
        ui.weak("UV Offset:");
        ui.add(egui::DragValue::new(&mut app.weapons.custom_camo.uv_offset[0]).speed(0.01).prefix("U:"));
        ui.add(egui::DragValue::new(&mut app.weapons.custom_camo.uv_offset[1]).speed(0.01).prefix("V:"));
    });
    if app.weapons.custom_camo.anim_mode == crate::weapon_camo::CamoAnimMode::ScrollUv {
        ui.horizontal(|ui| {
            ui.weak("Scroll /s:");
            ui.add(egui::DragValue::new(&mut app.weapons.custom_camo.scroll_speed[0]).speed(0.01).prefix("U:"));
            ui.add(egui::DragValue::new(&mut app.weapons.custom_camo.scroll_speed[1]).speed(0.01).prefix("V:"));
        });
    }
    if matches!(
        app.weapons.custom_camo.anim_mode,
        crate::weapon_camo::CamoAnimMode::HueCycle | crate::weapon_camo::CamoAnimMode::PulseGlow
    ) {
        ui.add(egui::Slider::new(&mut app.weapons.custom_camo.pulse_speed, 0.2..=10.0).text("Anim Speed"));
    }
    if app.weapons.custom_camo.anim_mode == crate::weapon_camo::CamoAnimMode::PulseGlow {
        ui.add(egui::Slider::new(&mut app.weapons.custom_camo.pulse_strength, 0.05..=0.95).text("Pulse Depth"));
    }
    ui.horizontal(|ui| {
        ui.weak("Color Tint:");
        ui.color_edit_button_rgb(&mut app.weapons.custom_camo.tint);
        if ui.small_button("Reset").clicked() {
            app.weapons.custom_camo.tint = [1.0, 1.0, 1.0];
        }
    });

    // Per-surface mask so artists can apply custom camo only to the receiver/body and skip optics/mags.
    if let Some(rig) = &app.weapons.rig {
        let w_start = rig.backdrop_verts;
        let w_end = rig.hands_base_verts.unwrap_or(rig.base_model.surfaces.len());
        let w_count = w_end.saturating_sub(w_start);
        if w_count > 0 {
            ui.separator();
            ui.strong(format!("Target Surfaces ({w_count})"));
            let mut mask_changed = false;
            ui.horizontal(|ui| {
                if ui.small_button("All").clicked() {
                    app.weapons.custom_camo.surface_mask = vec![true; w_count];
                    mask_changed = true;
                }
                if ui.small_button("None").clicked() {
                    app.weapons.custom_camo.surface_mask = vec![false; w_count];
                    mask_changed = true;
                }
            });
            for i in 0..w_count {
                let s_idx = w_start + i;
                let s_name = rig
                    .surface_tex
                    .get(s_idx)
                    .and_then(|t| t.color.as_deref())
                    .unwrap_or("untextured surface");
                if let Some(flag) = app.weapons.custom_camo.surface_mask.get_mut(i)
                    && ui.checkbox(flag, format!("#{i} {s_name}")).changed()
                {
                    mask_changed = true;
                }
            }
            if mask_changed {
                app.weapons.camo_tex_dirty = true;
            }
        }
    }
}

fn rigs_anims_scan_ui(app: &mut App, ui: &mut egui::Ui) {
    app.weapons.refresh_candidates(&app.models);

    // Always-visible Rigs & Animations scan/index status + controls.
    ui.strong("Rigs & Animations");
    let zone_scanning = app.models.zone_scan_running();
    let index_building = app.models.index_building();
    let surveying = app.models.is_surveying();
    let anim_scanning = app.anims.is_scanning();
    let rig_count = app.weapons.cached_cands.len();
    let anim_count = app.anims.anims.len();

    ui.horizontal_wrapped(|ui| {
        if surveying {
            ui.spinner();
            ui.weak("Surveying game folder…");
        } else if zone_scanning {
            ui.spinner();
            let (d, t) = app.models.zone_scan_progress();
            ui.weak(if t > 0 { format!("Scanning rigs {d}/{t}…") } else { "Scanning rigs…".to_string() });
        } else if index_building {
            ui.spinner();
            let (d, t) = app.models.index_build_progress();
            ui.weak(if t > 0 { format!("Indexing models {d}/{t}…") } else { "Indexing models…".to_string() });
        } else {
            let col = if rig_count > 0 { app.theme.colors.success } else { app.theme.colors.warning };
            ui.colored_label(crate::app::extras::col(col), format!("Rigs: {rig_count}"));
        }
        ui.weak("·");
        if anim_scanning {
            ui.spinner();
            let (d, t) = app.anims.scan_progress();
            ui.weak(if t > 0 { format!("Loading anims {d}/{t}…") } else { "Loading anims…".to_string() });
        } else {
            let col = if anim_count > 0 { app.theme.colors.success } else { app.theme.colors.warning };
            ui.colored_label(crate::app::extras::col(col), format!("Anims: {anim_count}"));
        }
    });

    ui.horizontal_wrapped(|ui| {
        let needs_models = rig_count == 0 && !zone_scanning && !index_building && !surveying;
        let needs_anims = anim_count == 0 && !anim_scanning;
        if (needs_models || needs_anims) && ui.small_button("Scan Rigs & Anims").clicked() {
            if needs_models {
                if app.models.supports_zone_model_scan() {
                    app.models.start_zone_scan();
                } else if app.models.supports_model_index() {
                    app.models.build_index();
                }
            }
            if needs_anims {
                app.start_anim_scan();
            }
        }
        if app.models.supports_zone_model_scan() {
            let lbl = if rig_count == 0 { "Scan Models" } else { "Rescan Models" };
            if ui.add_enabled(!zone_scanning, egui::Button::new(lbl).small()).clicked() {
                app.models.start_zone_scan();
            }
        }
        if app.models.supports_model_index() {
            let lbl = if rig_count == 0 { "Build Index" } else { "Rebuild Index" };
            if ui.add_enabled(!index_building, egui::Button::new(lbl).small()).clicked() {
                app.models.build_index();
            }
            if ui.add_enabled(!index_building, egui::Button::new("Load Index…").small()).clicked()
                && let Some(p) = rfd::FileDialog::new().add_filter("Model index", &["tsv", "txt"]).pick_file()
            {
                app.models.load_index(p);
            }
        }
        let anim_lbl = if anim_count == 0 { "Scan Anims" } else { "Rescan Anims" };
        if ui.add_enabled(!anim_scanning, egui::Button::new(anim_lbl).small()).clicked() {
            app.start_anim_scan();
        }
    });
}

fn rig_anims_ui(app: &mut App, ui: &mut egui::Ui, bundle: &crate::zone::iw_assets::WeaponBundle) {
    rigs_anims_scan_ui(app, ui);
    ui.separator();

    // Weapon model selector (handles weapons with multiple camos/variants or tag_origin placeholders).
    ui.strong("Weapon Model");
    let active_model = app
        .weapons
        .viewmodel_override
        .as_deref()
        .or_else(|| app.weapons.rig.as_ref().map(|r| r.base_model.name.as_str()))
        .unwrap_or("Auto")
        .to_string();
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut app.weapons.model_filter).hint_text("filter models…").desired_width(150.0));
        if ui.small_button("Auto").on_hover_text("Automatically pick the best indexed weapon model").clicked() {
            app.weapons.viewmodel_override = None;
            app.weapons.invalidate_rig();
        }
    });
    let mut picked_model: Option<Option<String>> = None;
    egui::ComboBox::from_id_salt("weap_model_picker")
        .selected_text(active_model)
        .width(ui.available_width() - 8.0)
        .show_ui(ui, |ui| {
            let q = app.weapons.model_filter.trim().to_ascii_lowercase();
            if ui.selectable_label(app.weapons.viewmodel_override.is_none(), "Auto (best match)").clicked() {
                picked_model = Some(None);
            }
            // Show weapon's own referenced models first.
            let mut own: Vec<&str> = Vec::new();
            for m in bundle.viewmodels.iter().chain(&bundle.worldmodels).map(String::as_str).chain(bundle.extra_models.iter().map(|(_, m)| m.as_str())) {
                if !m.is_empty() && !own.iter().any(|x| x.eq_ignore_ascii_case(m)) {
                    own.push(m);
                }
            }
            for m in &own {
                if !q.is_empty() && !m.to_ascii_lowercase().contains(&q) {
                    continue;
                }
                let sel = app.weapons.viewmodel_override.as_deref().is_some_and(|v| v.eq_ignore_ascii_case(m));
                if ui.selectable_label(sel, format!("{m} [weapon]")).clicked() {
                    picked_model = Some(Some((*m).to_string()));
                }
            }
            if !q.is_empty() {
                for name in app
                    .weapons
                    .cached_cand_names
                    .iter()
                    .filter(|n| n.to_ascii_lowercase().contains(&q))
                    .take(120)
                {
                    let sel = app.weapons.viewmodel_override.as_deref().is_some_and(|v| v.eq_ignore_ascii_case(name));
                    if ui.selectable_label(sel, name).clicked() {
                        picked_model = Some(Some(name.clone()));
                    }
                }
            }
        });
    if let Some(choice) = picked_model {
        app.weapons.viewmodel_override = choice;
        app.weapons.invalidate_rig();
    }
    ui.separator();

    // Viewhands selector: defaults to highest-compatibility supported viewhands (has tag_view + tag_weapon).
    ui.strong("Viewhands");
    if let Some(rig) = &app.weapons.rig {
        ui.weak(format!("{} · {}/{} bones matched", rig.attach_mode.label(), rig.bone_match.0, rig.bone_match.1));
    }
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut app.weapons.hands_filter).hint_text("filter viewhands…").desired_width(120.0));
        if ui.small_button("Base").on_hover_text("Reset to best supported viewhands for this weapon").clicked() {
            app.weapons.user_cleared_hands = false;
            app.weapons.overrides.viewhands_override = app.weapons.default_viewhands(bundle.hand_model.as_deref());
            app.weapons.invalidate_rig();
        }
        if ui.small_button("None").clicked() {
            app.weapons.user_cleared_hands = true;
            app.weapons.overrides.viewhands_override = None;
            app.weapons.invalidate_rig();
        }
        ui.checkbox(&mut app.weapons.hands_show_all, "All").on_hover_text("Include viewhands missing tag_view/tag_weapon");
    });
    let active_anim_ref = app
        .weapons
        .active_anim_name
        .as_deref()
        .and_then(|name| app.anims.anims.iter().find(|a| a.name.eq_ignore_ascii_case(name)))
        .and_then(|e| e.anim.as_ref().ok());
    let ranked_vh = app.weapons.ranked_viewhands(bundle.hand_model.as_deref(), active_anim_ref);
    let current_hands = app.weapons.overrides.viewhands_override.as_deref().unwrap_or("None");
    let mut picked_hands: Option<Option<String>> = None;
    egui::ComboBox::from_id_salt("weap_hands_picker").selected_text(current_hands).width(ui.available_width() - 8.0).show_ui(ui, |ui| {
        let q = app.weapons.hands_filter.trim().to_ascii_lowercase();
        if ui.selectable_label(app.weapons.overrides.viewhands_override.is_none(), "None (weapon only)").clicked() {
            picked_hands = Some(None);
        }
        let has_supported = ranked_vh.iter().any(|(_, sup, _)| *sup);
        for (name, sup, ov) in ranked_vh
            .iter()
            .filter(|(name, sup, _)| {
                let pass_compat = app.weapons.hands_show_all || !has_supported || *sup;
                let pass_q = q.is_empty() || name.to_ascii_lowercase().contains(&q);
                pass_compat && pass_q
            })
            .take(120)
        {
            let label = if crate::rig::is_base_viewhands_name(name) {
                format!("{name} [Base · {ov}b]")
            } else if *sup {
                format!("{name} [{ov}b]")
            } else {
                format!("{name} [unsupported]")
            };
            let sel = app.weapons.overrides.viewhands_override.as_deref().is_some_and(|h| h.eq_ignore_ascii_case(name));
            if ui.selectable_label(sel, label).clicked() {
                picked_hands = Some(Some(name.clone()));
            }
        }
    });
    if let Some(choice) = picked_hands {
        app.weapons.user_cleared_hands = choice.is_none();
        app.weapons.overrides.viewhands_override = choice;
        app.weapons.invalidate_rig();
    }

    ui.separator();
    ui.strong(format!("Weapon Slots ({})", bundle.anims.len()));
    let mut pick_slot = None;
    for a in &bundle.anims {
        let override_name = app.weapons.overrides.anim_overrides.get(&a.slot);
        let eff = override_name.map(String::as_str).unwrap_or(a.anim_name.as_str());
        let label = if override_name.is_some() {
            format!("{}* -> {eff}", a.slot)
        } else {
            format!("{} -> {eff}", a.slot)
        };
        if ui.selectable_label(app.weapons.active_slot.as_deref() == Some(&a.slot), label).clicked() {
            pick_slot = Some((a.slot.clone(), eff.to_string()));
        }
    }
    if let Some((slot, anim_name)) = pick_slot {
        app.weapons.assign_slot_target.clone_from(&slot);
        app.weapons.active_slot = Some(slot);
        app.weapons.active_anim_name = Some(anim_name);
        app.weapons.anim_frame = 0.0;
    }

    ui.separator();
    ui.strong("XAnim Override");
    ui.weak("Override any weapon slot with any loaded XAnim (non-destructive).");
    ui.horizontal(|ui| {
        ui.label("Slot:");
        egui::ComboBox::from_id_salt("weap_assign_slot").selected_text(&app.weapons.assign_slot_target).show_ui(ui, |ui| {
            let slots = if bundle.game == "codol" {
                crate::zone::iw_assets::CODOL_WEAP_ANIM_SLOTS
            } else {
                crate::zone::iw_assets::WEAP_ANIM_SLOTS
            };
            for &slot in slots {
                ui.selectable_value(&mut app.weapons.assign_slot_target, slot.to_string(), slot);
            }
        });
    });
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut app.weapons.xanim_filter).hint_text("search all XAnims…").desired_width(180.0));
        ui.checkbox(&mut app.weapons.xanim_compat_only, "Compat");
    });
    let q = app.weapons.xanim_filter.trim().to_ascii_lowercase();
    let skel_bones: std::collections::HashSet<String> = app
        .weapons
        .rig
        .as_ref()
        .map(|r| r.weapon_skel.names.iter().map(|n| n.to_ascii_lowercase()).collect())
        .unwrap_or_default();
    let mut shown = 0usize;
    for e in &app.anims.anims {
        if shown >= 80 {
            break;
        }
        if !q.is_empty() && !e.name.to_ascii_lowercase().contains(&q) {
            continue;
        }
        if app.weapons.xanim_compat_only && !skel_bones.is_empty() {
            let matches = e
                .anim
                .as_ref()
                .ok()
                .is_some_and(|a| a.tracks.iter().any(|t| skel_bones.contains(&t.name.to_ascii_lowercase())));
            if !matches {
                continue;
            }
        }
        shown += 1;
        ui.horizontal(|ui| {
            if ui.small_button("Play").clicked() {
                app.weapons.active_anim_name = Some(e.name.clone());
                app.weapons.anim_frame = 0.0;
                app.weapons.anim_playing = true;
            }
            if ui.small_button("Assign").clicked() {
                let slot = app.weapons.assign_slot_target.clone();
                app.weapons.overrides.anim_overrides.insert(slot.clone(), e.name.clone());
                app.weapons.active_slot = Some(slot);
                app.weapons.active_anim_name = Some(e.name.clone());
                app.weapons.anim_frame = 0.0;
            }
            ui.monospace(&e.name);
        });
    }
    if !app.weapons.overrides.anim_overrides.is_empty() && ui.small_button("Clear all slot overrides").clicked() {
        app.weapons.overrides.anim_overrides.clear();
    }
}

fn attributes_ui(app: &mut App, ui: &mut egui::Ui) {
    let stats = &app.weapons.stats;
    if stats.attrs.is_empty() {
        ui.weak("No binary weapon record captured for this weapon layout (CoDOL v461 / QA / IW4 records decode all mapped fields).");
        return;
    }
    ui.horizontal(|ui| {
        ui.weak(format!(
            "Layout: {} · {} fields",
            stats.layout.map_or("unknown", crate::weapon_def::WeaponLayout::label),
            stats.attrs.len()
        ));
        ui.add(egui::TextEdit::singleline(&mut app.weapons.attr_filter).hint_text("filter attrs…").desired_width(120.0));
    });
    let q = app.weapons.attr_filter.trim().to_ascii_lowercase();
    for cat in WeaponAttrCategory::ALL {
        let items: Vec<_> = stats
            .attrs
            .iter()
            .filter(|a| a.category == cat && (q.is_empty() || a.name.to_ascii_lowercase().contains(&q)))
            .collect();
        if items.is_empty() {
            continue;
        }
        egui::CollapsingHeader::new(format!("{} ({})", cat.label(), items.len()))
            .default_open(matches!(cat, WeaponAttrCategory::Timing | WeaponAttrCategory::AdsOptics | WeaponAttrCategory::RecoilKick))
            .show(ui, |ui| {
                egui::Grid::new(format!("weap_attr_{:?}", cat)).num_columns(3).spacing([8.0, 4.0]).show(ui, |ui| {
                    for a in items {
                        ui.monospace(a.name);
                        ui.monospace(a.value.format(a.unit));
                        let tag_col = match a.confidence {
                            FieldConfidence::Verified => app.theme.colors.success,
                            FieldConfidence::Partial => app.theme.colors.warning,
                            FieldConfidence::Unmapped => app.theme.colors.muted,
                        };
                        ui.colored_label(crate::app::extras::col(tag_col), a.confidence.tag());
                        ui.end_row();
                    }
                });
            });
    }
}

fn parts_bones_ui(app: &mut App, ui: &mut egui::Ui, bundle: &crate::zone::iw_assets::WeaponBundle) {
    ui.strong("Models");
    for m in &bundle.viewmodels {
        ui.monospace(format!("viewmodel:   {m}"));
    }
    for m in &bundle.worldmodels {
        ui.monospace(format!("worldmodel:  {m}"));
    }
    for (role, m) in &bundle.extra_models {
        ui.monospace(format!("{role:<12} {m}"));
    }
    ui.separator();
    ui.strong(format!("Modular Attachments ({})", bundle.attachments.len()));
    if bundle.attachments.is_empty() {
        ui.weak("No modular CoDOL recipe attachments on this weapon.");
    } else {
        ui.horizontal(|ui| {
            if ui.small_button("Defaults").clicked() {
                app.weapons.active_attachments = bundle
                    .attachments
                    .iter()
                    .filter(|a| a.is_default)
                    .map(|a| format!("{}:{}", a.group, a.item))
                    .collect();
                app.weapons.invalidate_rig();
            }
            if ui.small_button("None").clicked() {
                app.weapons.active_attachments.clear();
                app.weapons.invalidate_rig();
            }
        });
        for att in &bundle.attachments {
            let key = format!("{}:{}", att.group, att.item);
            let mut active = app.weapons.active_attachments.contains(&key);
            let lbl = if att.is_default {
                format!("{} [{}] @ {} [default]", att.item, att.group, att.tag)
            } else {
                format!("{} [{}] @ {}", att.item, att.group, att.tag)
            };
            if ui.checkbox(&mut active, lbl).on_hover_text(format!("Model: {}", att.viewmodel)).changed() {
                if active {
                    app.weapons.active_attachments.insert(key);
                } else {
                    app.weapons.active_attachments.remove(&key);
                }
                app.weapons.invalidate_rig();
            }
        }
    }
    ui.separator();
    ui.strong(format!("HideTags ({})", bundle.hide_tags.len()));
    if bundle.hide_tags.is_empty() {
        ui.weak("No hideTags declared on this weapon.");
    } else {
        for tag in &bundle.hide_tags {
            let mut hidden = app.weapons.overrides.hidden_tags.contains(tag);
            if ui.checkbox(&mut hidden, tag).changed() {
                if hidden {
                    app.weapons.overrides.hidden_tags.insert(tag.clone());
                } else {
                    app.weapons.overrides.hidden_tags.remove(tag);
                }
            }
        }
    }
    ui.separator();
    if let Some(rig) = &app.weapons.rig {
        ui.strong(format!("Skeleton & Moving Parts ({} bones)", rig.weapon_skel.names.len()));
        ui.weak("Click a bone to highlight it in the 3D viewport.");
        for name in &rig.weapon_skel.names {
            let role = WeaponPartRole::classify(name);
            let sel = app.weapons.selected_bone.as_deref().is_some_and(|b| b.eq_ignore_ascii_case(name));
            if ui.selectable_label(sel, format!("{name}  [{}]", role.label())).clicked() {
                app.weapons.selected_bone = if sel { None } else { Some(name.to_string()) };
            }
        }
    }
}

fn recoil_sim_ui(app: &mut App, ui: &mut egui::Ui) {
    let stats = &app.weapons.stats;
    ui.strong("Live Simulation");
    ui.horizontal_wrapped(|ui| {
        if ui.button("Fire 1").clicked() {
            app.weapons.sim.fire_once(stats);
        }
        if ui.button("Burst 3").clicked() {
            app.weapons.sim.trigger_burst(3);
        }
        if ui.button("Full auto (10)").clicked() {
            app.weapons.sim.trigger_burst(10);
        }
        if ui.button("Reload").clicked() {
            app.weapons.sim.start_reload(stats);
        }
        if ui.button("Reset").clicked() {
            app.weapons.sim.reset(stats);
        }
    });
    ui.separator();
    ui.horizontal(|ui| {
        ui.strong("FOV & Viewmodel Placement");
        let lock_lbl = if app.weapons.overrides.fov_locked { "FOV: Locked" } else { "FOV: Unlocked" };
        if ui
            .selectable_label(app.weapons.overrides.fov_locked, lock_lbl)
            .on_hover_text("Lock FOV sliders & scroll-wheel so viewmodel FOV stays fixed at retail 65°")
            .clicked()
        {
            app.weapons.overrides.fov_locked = !app.weapons.overrides.fov_locked;
        }
        if ui.small_button("Reset").clicked() {
            app.weapons.overrides.viewmodel_fov = 65.0;
            app.weapons.overrides.hip_fov = 65.0;
            app.weapons.overrides.viewmodel_offset = [0.0; 3];
        }
    });
    ui.add_enabled(
        !app.weapons.overrides.fov_locked,
        egui::Slider::new(&mut app.weapons.overrides.viewmodel_fov, 45.0..=95.0).text("Viewmodel / Hands FOV (°)"),
    );
    ui.add_enabled(
        !app.weapons.overrides.fov_locked,
        egui::Slider::new(&mut app.weapons.overrides.hip_fov, 55.0..=120.0).text("World / Hip FOV (°)"),
    );
    ui.add(egui::Slider::new(&mut app.weapons.sim.ads_target, 0.0..=1.0).text("ADS blend"));
    ui.separator();
    ui.strong("Gun Position Offset (cg_gun_x / y / z)");
    ui.add(egui::Slider::new(&mut app.weapons.overrides.viewmodel_offset[0], -10.0..=10.0).text("cg_gun_x (Forward u)"));
    ui.add(egui::Slider::new(&mut app.weapons.overrides.viewmodel_offset[1], -10.0..=10.0).text("cg_gun_y (Left/Right u)"));
    ui.add(egui::Slider::new(&mut app.weapons.overrides.viewmodel_offset[2], -10.0..=10.0).text("cg_gun_z (Up/Down u)"));
    ui.separator();
    egui::Grid::new("weap_sim_telemetry").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
        ui.weak("RPM");
        ui.monospace(stats.rpm().map_or("—".into(), |r| format!("{r:.0}")));
        ui.end_row();
        ui.weak("Shots fired / shells");
        ui.monospace(format!("{} / {}", app.weapons.sim.shots_fired, app.weapons.sim.shell_eject_count));
        ui.end_row();
        ui.weak("Gun kick (P / Y / back)");
        ui.monospace(format!("{:.2}° / {:.2}° / {:.2} u", app.weapons.sim.gun_kick[0], app.weapons.sim.gun_kick[1], app.weapons.sim.gun_kick[2]));
        ui.end_row();
        ui.weak("View kick (P / Y)");
        ui.monospace(format!("{:.2}° / {:.2}°", app.weapons.sim.view_kick[0], app.weapons.sim.view_kick[1]));
        ui.end_row();
        ui.weak("Headshake (P / Y)");
        ui.monospace(format!("{:.2}° / {:.2}°", app.weapons.sim.head_shake[0], app.weapons.sim.head_shake[1]));
        ui.end_row();
        ui.weak("Kick center speed (ADS / Hip)");
        ui.monospace(format!(
            "{} / {} °/s",
            stats.ads_view_kick_center_speed.map_or("—".into(), |v| format!("{v:.0}")),
            stats.hip_view_kick_center_speed.map_or("—".into(), |v| format!("{v:.0}")),
        ));
        ui.end_row();
    });
}

fn port_export_ui(app: &mut App, ui: &mut egui::Ui, bundle: &crate::zone::iw_assets::WeaponBundle) {
    ui.strong("Export Preset & Formats");
    let mut preset = app.weapons.opts.preset;
    egui::ComboBox::from_id_salt("weapon_preset")
        .selected_text(WeaponPreset::ALL.iter().find(|(p, _)| *p == preset).map_or("", |(_, l)| *l))
        .show_ui(ui, |ui| {
            for (p, label) in WeaponPreset::ALL {
                if ui.selectable_value(&mut preset, p, label).clicked() {
                    app.weapons.opts = p.to_options();
                }
            }
        });
    let o = &mut app.weapons.opts;
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut o.export.formats.cast, "Cast");
        ui.checkbox(&mut o.export.formats.separate_cast_anims, "Sep. anims");
        ui.checkbox(&mut o.export.formats.xmodel_export, "XMODEL_EXPORT");
        ui.checkbox(&mut o.export.formats.xanim_export, "XANIM_EXPORT");
        ui.checkbox(&mut o.export.formats.semodel, "SEModel");
        ui.checkbox(&mut o.export.formats.seanim, "SEAnim");
        ui.checkbox(&mut o.export.formats.glb, "glTF");
    });
    ui.horizontal_wrapped(|ui| {
        egui::ComboBox::from_id_salt("weap_img_fmt").selected_text(o.export.image_format.label()).show_ui(ui, |ui| {
            for (fmt, label) in ImageFormat::ALL {
                ui.selectable_value(&mut o.export.image_format, fmt, label);
            }
        });
        egui::ComboBox::from_id_salt("weap_norm_fix")
            .selected_text(NormalFix::ALL.iter().find(|(n, _)| *n == o.export.normal_fix).map_or("", |(_, l)| *l))
            .show_ui(ui, |ui| {
                for (nf, label) in NormalFix::ALL {
                    ui.selectable_value(&mut o.export.normal_fix, nf, label);
                }
            });
        egui::ComboBox::from_id_salt("weap_tex_pack")
            .selected_text(TexturePackMode::ALL.iter().find(|(p, _)| *p == o.export.texture_pack).map_or("", |(_, l)| *l))
            .show_ui(ui, |ui| {
                for (pm, label) in TexturePackMode::ALL {
                    ui.selectable_value(&mut o.export.texture_pack, pm, label);
                }
            });
    });
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut o.all_lods, "All LODs");
        ui.checkbox(&mut o.export.bake, "Bake anims");
        ui.checkbox(&mut o.gdt, "GDT");
    });
    ui.separator();

    ui.strong("Rig Profile JSON (Blender / LLM)");
    ui.horizontal(|ui| {
        if ui.button("Save profile…").clicked() {
            if let Some(p) = rfd::FileDialog::new()
                .set_file_name(format!("{}.weapon-profile.json", bundle.name))
                .save_file()
            {
                app.weapons.last_report = Some(match app.weapons.overrides.save(&p) {
                    Ok(()) => WeaponReport::Ok(format!("Saved profile -> {}", p.display()), Some(p)),
                    Err(e) => WeaponReport::Err(format!("{e:#}")),
                });
            }
        }
        if ui.button("Load profile…").clicked() {
            if let Some(p) = rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file() {
                app.weapons.last_report = Some(match WeaponRigOverrides::load(&p) {
                    Ok(ov) => {
                        app.weapons.overrides = ov;
                        app.weapons.invalidate_rig();
                        WeaponReport::Ok(format!("Loaded profile <- {}", p.display()), Some(p))
                    }
                    Err(e) => WeaponReport::Err(format!("{e:#}")),
                });
            }
        }
    });
    ui.separator();
    ui.strong("Export Bundle");
    ui.weak(format!(
        "Viewhands: {} · Slot overrides: {}",
        app.weapons.overrides.viewhands_override.as_deref().unwrap_or("none"),
        app.weapons.overrides.anim_overrides.len()
    ));
    let ready = app.weapons.selected.is_some() && !app.weapons.is_busy();
    if ui.add_enabled(ready, egui::Button::new("Export weapon bundle…")).clicked() {
        app.export_selected_weapon();
    }
    if let Some(report) = &app.weapons.last_report {
        match report {
            WeaponReport::Busy(msg) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.weak(msg);
                });
            }
            WeaponReport::Ok(msg, dir) => {
                ui.colored_label(crate::app::extras::col(app.theme.colors.success), msg);
                if let Some(d) = dir {
                    if ui.small_button("Show in folder").clicked() {
                        super::workflow::reveal(d);
                    }
                }
            }
            WeaponReport::Err(msg) => {
                ui.colored_label(crate::app::extras::col(app.theme.colors.error), msg);
            }
        }
    }
    ui.separator();
    ui.strong("Dependencies");
    ui.monospace(format!("viewmodels: {}", bundle.viewmodels.len()));
    ui.monospace(format!("worldmodels: {}", bundle.worldmodels.len()));
    ui.monospace(format!("anims: {}", bundle.anims.len()));
    ui.monospace(format!("sound aliases: {}", bundle.sound_aliases.len()));
    ui.monospace(format!("notetrack sounds: {}", bundle.notetrack_sounds.len()));
    ui.monospace(format!("effects: {}", bundle.effects.len()));
    ui.monospace(format!("materials: {}", bundle.materials.len()));
}
