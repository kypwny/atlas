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
        WeaponInspectorTab::Attributes => attributes_ui(app, ui),
        WeaponInspectorTab::PartsBones => parts_bones_ui(app, ui, &bundle),
        WeaponInspectorTab::RecoilSim => recoil_sim_ui(app, ui),
        WeaponInspectorTab::PortExport => port_export_ui(app, ui, &bundle),
    });
}

fn rig_anims_ui(app: &mut App, ui: &mut egui::Ui, bundle: &crate::zone::iw_assets::WeaponBundle) {
    app.weapons.refresh_candidates(&app.models);
    if app.weapons.cached_cands.is_empty() {
        ui.weak("Model skeletons are still indexing in the background.");
        ui.horizontal(|ui| {
            if app.models.can_scan_zone_models() && ui.small_button("Scan now").clicked() {
                app.models.start_zone_scan();
            }
            if app.models.can_build_index() && ui.small_button("Build index").clicked() {
                app.models.build_index();
            }
        });
    }
    if app.anims.anims.is_empty() {
        ui.horizontal(|ui| {
            ui.weak("Animations not loaded yet.");
            if ui.small_button("Load anims").clicked() {
                app.start_anim_scan();
            }
        });
    }

    // Viewhands selector (defaults to base viewhands; swappable with any operator viewhands).
    ui.strong("Viewhands");
    if let Some(rig) = &app.weapons.rig {
        ui.weak(format!("{} · {}/{} bones matched", rig.attach_mode.label(), rig.bone_match.0, rig.bone_match.1));
    }
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut app.weapons.hands_filter).hint_text("filter viewhands…").desired_width(150.0));
        if ui.small_button("Base").on_hover_text("Reset to default base viewhands").clicked() {
            app.weapons.overrides.viewhands_override = app.weapons.default_viewhands(bundle.hand_model.as_deref());
            app.weapons.invalidate_rig();
        }
        if ui.small_button("None").clicked() {
            app.weapons.overrides.viewhands_override = None;
            app.weapons.invalidate_rig();
        }
    });
    let current_hands = app.weapons.overrides.viewhands_override.as_deref().unwrap_or("None");
    let mut picked_hands: Option<Option<String>> = None;
    egui::ComboBox::from_id_salt("weap_hands_picker").selected_text(current_hands).width(ui.available_width() - 8.0).show_ui(ui, |ui| {
        let q = app.weapons.hands_filter.trim().to_ascii_lowercase();
        if ui.selectable_label(app.weapons.overrides.viewhands_override.is_none(), "None (weapon only)").clicked() {
            picked_hands = Some(None);
        }
        for name in app.weapons.cached_cand_names.iter().filter(|name| {
            let n = name.to_ascii_lowercase();
            if q.is_empty() {
                crate::rig::is_viewhands_name(&n) || bundle.hand_model.as_deref().is_some_and(|h| h.eq_ignore_ascii_case(&n))
            } else {
                n.contains(&q)
            }
        }).take(120) {
            let label = if crate::rig::is_base_viewhands_name(name) {
                format!("{name} [Base]")
            } else {
                name.clone()
            };
            let sel = app.weapons.overrides.viewhands_override.as_deref().is_some_and(|h| h.eq_ignore_ascii_case(name));
            if ui.selectable_label(sel, label).clicked() {
                picked_hands = Some(Some(name.clone()));
            }
        }
    });
    if let Some(choice) = picked_hands {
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
    ui.strong("Unlocked XAnim Associator");
    ui.weak("Assign any loaded XAnim to any weapon slot (non-destructive override).");
    ui.horizontal(|ui| {
        ui.label("Slot:");
        egui::ComboBox::from_id_salt("weap_assign_slot").selected_text(&app.weapons.assign_slot_target).show_ui(ui, |ui| {
            for &slot in crate::zone::iw_assets::WEAP_ANIM_SLOTS {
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
    ui.add(egui::Slider::new(&mut app.weapons.overrides.hip_fov, 40.0..=100.0).text("Hip FOV (°)"));
    ui.add(egui::Slider::new(&mut app.weapons.sim.ads_target, 0.0..=1.0).text("ADS blend"));
    ui.separator();
    ui.strong("Viewmodel Offset");
    ui.horizontal(|ui| {
        for (i, lbl) in ["X", "Y", "Z"].iter().enumerate() {
            ui.add(egui::DragValue::new(&mut app.weapons.overrides.viewmodel_offset[i]).speed(0.1).prefix(format!("{lbl}:")));
        }
    });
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
