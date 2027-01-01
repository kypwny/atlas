//! The Weapons tab ("Weapon Workbench & Viewmodel Simulator"):
//! - Textured Vulkan 3D viewmodel simulation attached to selectable viewhands
//! - Procedural zero-retail-asset 3D backdrops (Firing Range, Studio Cyclorama, Minimal Dark)
//! - Unlocked XAnim browser & arbitrary weapon-slot associator with live scrubbing
//! - Real CoDOL v461 (4,124 B) attribute decoding, timing/reload timeline, recoil/headshake simulation
//! - JSON rig profile round-trip for Blender & LLM-assisted modding + one-click bundle export

use super::App;
use super::weapon_inspector;
use crate::anim::Animation;
use crate::export::weapon::{self, GameKind, WeaponCatalog, WeaponExportOptions, WeaponExportReport};
use crate::model::Model;
use crate::modelindex::{MaterialState, Skeleton, SurfaceTextures};
use crate::modeltab::PreviewLoad;
use crate::modeltex::{self, TexImage};
use crate::pose;
use crate::rig::{AttachMode, find_base_viewhands, is_base_viewhands_name, is_viewhands_name};
use crate::source::Catalog;
use crate::viewer::{self, Camera, Cull, Shading, Viewer};
use crate::weapon_def::{self, WeaponBackdrop, WeaponRigOverrides, WeaponSim, WeaponStats};
use crate::zone::iw_assets::{SoundAliasDef, WeaponBundle};
use eframe::egui::{self, Color32, Pos2, Rect};
use glam::{Quat, Vec3};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

enum WeaponScanMsg {
    Batch {
        game: GameKind,
        weapons: Vec<WeaponBundle>,
        sound_aliases: Vec<SoundAliasDef>,
    },
    Done(Result<WeaponCatalog, String>),
}

/// Discriminated FPS animation state machine for live play-feel in First-Person mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum FpvAnimPhase {
    #[default]
    Idle,
    Raise,
    Fire,
    Reload,
    SprintIn,
    SprintLoop,
    SprintOut,
    AdsUp,
    Melee,
    Inspect,
}

/// Discriminated inspector tab state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum WeaponInspectorTab {
    #[default]
    RigAnims,
    CamoStudio,
    Attributes,
    PartsBones,
    RecoilSim,
    PortExport,
}

impl WeaponInspectorTab {
    pub(super) const ALL: [(Self, &'static str); 6] = [
        (Self::RigAnims, "Rig & Anims"),
        (Self::CamoStudio, "Camo Studio"),
        (Self::Attributes, "Attributes"),
        (Self::PartsBones, "Parts & Bones"),
        (Self::RecoilSim, "Recoil & Sim"),
        (Self::PortExport, "Port & Export"),
    ];
}

/// Viewmodel camera mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum WeaponCameraMode {
    #[default]
    FirstPerson,
    Orbit,
}

/// Strongly typed export/profile operation status (replaces `(bool, String, Option<PathBuf>)`).
#[derive(Clone, Debug)]
pub(super) enum WeaponReport {
    Busy(String),
    Ok(String, Option<PathBuf>),
    Err(String),
}

/// One modular attachment sub-model (barrel, stock, mag, grip, optic) mounted onto a weapon bone tag.
pub(super) struct AttachedPartRig {
    pub(super) tag: String,
    pub(super) surface_range: std::ops::Range<usize>,
    pub(super) weights: Vec<Vec<Vec<(u32, f32)>>>,
    pub(super) skel: Skeleton,
    pub(super) bind: Vec<pose::Xform>,
}

pub(super) struct ComposedRig {
    pub(super) base_model: Model,
    pub(super) posed_model: Model,
    pub(super) weapon_surface_end: usize,
    pub(super) weapon_weights: Vec<Vec<Vec<(u32, f32)>>>,
    pub(super) weapon_skel: Skeleton,
    pub(super) weapon_bind: Vec<pose::Xform>,
    pub(super) attached_parts: Vec<AttachedPartRig>,
    pub(super) hands_base_verts: Option<usize>,
    pub(super) hands_weights: Vec<Vec<Vec<(u32, f32)>>>,
    pub(super) hands_skel: Option<Skeleton>,
    pub(super) hands_bind: Vec<pose::Xform>,
    pub(super) surface_tex: Vec<SurfaceTextures>,
    pub(super) surface_states: Vec<Option<MaterialState>>,
    pub(super) surface_env: Vec<Option<[f32; 4]>>,
    pub(super) surface_visible: Vec<bool>,
    pub(super) backdrop_verts: usize,
    pub(super) bone_match: (usize, usize),
    pub(super) attach_mode: AttachMode,
    pub(super) last_bones: Vec<pose::Xform>,
}

pub(super) struct WeaponState {
    pub(super) catalog: Option<Arc<WeaponCatalog>>,
    for_root: Option<PathBuf>,
    filter: String,
    applied: Option<(String, crate::settings::SortKey, crate::settings::SortDir, usize)>,
    pub(super) visible: Vec<usize>,
    pub(super) selected: Option<usize>,
    selected_weapon_name: Option<String>,
    pub(super) opts: WeaponExportOptions,
    pub(super) overrides: WeaponRigOverrides,
    pub(super) stats: WeaponStats,
    pub(super) sim: WeaponSim,
    pub(super) backdrop: WeaponBackdrop,
    pub(super) inspector_tab: WeaponInspectorTab,
    pub(super) camera_mode: WeaponCameraMode,
    pub(super) shading: Shading,
    pub(super) textured: bool,
    pub(super) show_grid: bool,
    pub(super) active_slot: Option<String>,
    pub(super) active_anim_name: Option<String>,
    pub(super) anim_frame: f32,
    pub(super) anim_playing: bool,
    pub(super) anim_looping: bool,
    pub(super) anim_speed: f32,
    pub(super) selected_bone: Option<String>,
    pub(super) viewmodel_override: Option<String>,
    pub(super) model_filter: String,
    pub(super) hands_filter: String,
    pub(super) hands_show_all: bool,
    pub(super) xanim_filter: String,
    pub(super) xanim_compat_only: bool,
    pub(super) assign_slot_target: String,
    pub(super) attr_filter: String,
    pub(super) message: Option<String>,
    scan_error: Option<String>,
    pub(super) last_report: Option<WeaponReport>,
    progress: Arc<(AtomicUsize, AtomicUsize)>,
    rx: Option<Receiver<WeaponScanMsg>>,
    export_rx: Option<Receiver<Result<(WeaponExportReport, PathBuf), String>>>,
    viewer: Option<Viewer>,
    camera: Camera,
    pub(super) rig: Option<ComposedRig>,
    rig_key: Option<(String, Option<String>, WeaponBackdrop, usize, u64)>,
    pub(super) active_attachments: std::collections::BTreeSet<String>,
    pub(super) rig_error: Option<String>,
    uploaded: bool,
    /// Dirty key avoiding redundant CPU skinning + GPU vertex uploads when pose/sim inputs are unchanged.
    last_pose_key: Option<(Option<String>, bool, u32, u32, [u32; 7], [u32; 3], [u32; 3], bool)>,
    tex_tx: Sender<(String, Result<TexImage, String>)>,
    tex_rx: Receiver<(String, Result<TexImage, String>)>,
    tex_requested: HashSet<String>,
    images: Option<Arc<Catalog>>,
    images_ptr: usize,
    /// Cached model candidates refreshed only when `models.preview_key()` changes (avoids per-frame rebuilds).
    pub(super) cached_cands: Vec<crate::modeltab::PreviewModel>,
    pub(super) cached_cand_names: Vec<String>,
    cached_cands_key: Option<usize>,
    /// Tracks which root already had automatic rig/anim scan triggered on entering Weapons.
    auto_scan_for_root: Option<PathBuf>,
    /// True when the user explicitly chose `None (weapon only)` so auto-defaulting does not override it.
    pub(super) user_cleared_hands: bool,
    /// Mouse-locked first-person POV simulation state.
    cursor_locked: bool,
    cursor_grab_applied: bool,
    skip_next_mouse_delta: bool,
    pub(super) fpv_kin: crate::fpv_sim::FpvKinematics,
    fp_vel_z: f32,
    fp_z_offset: f32,
    auto_fire_timer: f32,
    fpv_phase: FpvAnimPhase,
    was_sprinting: bool,
    was_ads: bool,
    /// Interactive Custom Camo & Animated Shader Preview Studio state.
    pub(super) custom_camo: crate::weapon_camo::CustomCamoState,
    pub(super) custom_camo_img: Option<TexImage>,
    pub(super) camo_tex_dirty: bool,
    pub(super) camo_error: Option<String>,
    /// Active CoDOL 3.19 retail detail-map skin (`weapon_detail_*` + `detailScale`).
    pub(super) active_detail_camo: Option<crate::zone::iw_assets::WeaponDetailCamo>,
}

impl Default for WeaponState {
    fn default() -> Self {
        let (tex_tx, tex_rx) = channel();
        Self {
            catalog: None,
            for_root: None,
            filter: String::new(),
            applied: None,
            visible: Vec::new(),
            selected: None,
            selected_weapon_name: None,
            opts: WeaponExportOptions::default(),
            overrides: WeaponRigOverrides::default(),
            stats: WeaponStats::default(),
            sim: WeaponSim::default(),
            backdrop: WeaponBackdrop::SkyboxRange,
            inspector_tab: WeaponInspectorTab::RigAnims,
            camera_mode: WeaponCameraMode::FirstPerson,
            shading: Shading::Textured,
            textured: true,
            show_grid: false,
            active_slot: None,
            active_anim_name: None,
            anim_frame: 0.0,
            anim_playing: true,
            anim_looping: true,
            anim_speed: 1.0,
            selected_bone: None,
            viewmodel_override: None,
            model_filter: String::new(),
            hands_filter: String::new(),
            hands_show_all: false,
            xanim_filter: String::new(),
            xanim_compat_only: false,
            assign_slot_target: "WEAP_ANIM_IDLE".to_string(),
            attr_filter: String::new(),
            message: None,
            scan_error: None,
            last_report: None,
            progress: Arc::new(Default::default()),
            rx: None,
            export_rx: None,
            viewer: None,
            camera: Camera { yaw: std::f32::consts::PI, pitch: 0.0, dist: 24.0, target: Vec3::new(24.0, 0.0, 0.0), radius: 600.0 },
            rig: None,
            rig_key: None,
            active_attachments: std::collections::BTreeSet::new(),
            rig_error: None,
            uploaded: false,
            last_pose_key: None,
            tex_tx,
            tex_rx,
            tex_requested: HashSet::new(),
            images: None,
            images_ptr: 0,
            cached_cands: Vec::new(),
            cached_cand_names: Vec::new(),
            cached_cands_key: None,
            auto_scan_for_root: None,
            user_cleared_hands: false,
            cursor_locked: false,
            cursor_grab_applied: false,
            skip_next_mouse_delta: false,
            fpv_kin: crate::fpv_sim::FpvKinematics::default(),
            fp_vel_z: 0.0,
            fp_z_offset: 0.0,
            auto_fire_timer: 0.0,
            fpv_phase: FpvAnimPhase::Idle,
            was_sprinting: false,
            was_ads: false,
            custom_camo: crate::weapon_camo::CustomCamoState::default(),
            custom_camo_img: None,
            camo_tex_dirty: false,
            camo_error: None,
            active_detail_camo: None,
        }
    }
}

impl WeaponState {
    pub(super) fn set_cursor_locked(&mut self, ctx: &egui::Context, locked: bool) {
        self.cursor_locked = locked;
        if locked != self.cursor_grab_applied {
            let grab = if locked { egui::CursorGrab::Locked } else { egui::CursorGrab::None };
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(grab));
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(!locked));
            self.cursor_grab_applied = locked;
            if locked {
                self.skip_next_mouse_delta = true;
            }
        }
    }

    pub(super) fn release_cursor_lock(&mut self, ctx: &egui::Context) {
        if self.cursor_locked || self.cursor_grab_applied {
            self.set_cursor_locked(ctx, false);
        }
    }
    pub(super) fn refresh_candidates(&mut self, models: &crate::modeltab::ModelTab) {
        let key = models.preview_key();
        if self.cached_cands_key == Some(key) {
            return;
        }
        self.cached_cands_key = Some(key);
        self.cached_cands = models.preview_models();
        self.cached_cand_names = self.cached_cands.iter().map(|c| c.name.clone()).collect();
        if self.rig.is_none() {
            self.rig_key = None;
        }
    }

    /// Ranks viewhands candidates by true compatibility with the active weapon/animation:
    /// requires `tag_weapon` (or `tag_weapon_right`/`j_gun`) and prefers `tag_view` + high bone overlap.
    pub(super) fn ranked_viewhands(&self, stock: Option<&str>, anim: Option<&Animation>) -> Vec<(String, bool, usize)> {
        let anim_bones: HashSet<String> = anim
            .map(|a| a.tracks.iter().map(|t| t.name.to_ascii_lowercase()).collect())
            .unwrap_or_default();
        let mut scored: Vec<(bool, bool, bool, usize, String)> = Vec::new();
        for c in &self.cached_cands {
            let is_stock = stock
                .filter(|s| is_viewhands_name(s))
                .is_some_and(|s| s.trim_start_matches(',').eq_ignore_ascii_case(&c.name));
            if !is_viewhands_name(&c.name) && !is_stock {
                continue;
            }
            let has_weapon_tag = c.bones.contains("tag_weapon")
                || c.bones.contains("tag_weapon_right")
                || c.bones.contains("j_gun");
            let has_view_tag = c.bones.contains("tag_view");
            let supported = has_weapon_tag && (has_view_tag || c.bones.len() >= 12);
            let overlap = if anim_bones.is_empty() {
                c.bones.len()
            } else {
                c.bones.iter().filter(|b| anim_bones.contains(*b)).count()
            };
            let is_base = is_base_viewhands_name(&c.name);
            scored.push((supported, is_stock, is_base, overlap, c.name.clone()));
        }
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| b.3.cmp(&a.3))
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.4.to_ascii_lowercase().cmp(&b.4.to_ascii_lowercase()))
        });
        scored.into_iter().map(|(sup, _, _, ov, name)| (name, sup, ov)).collect()
    }

    pub(super) fn default_viewhands(&self, stock: Option<&str>) -> Option<String> {
        let ranked = self.ranked_viewhands(stock, None);
        if let Some((best, _, _)) = ranked.iter().find(|(_, sup, _)| *sup) {
            return Some(best.clone());
        }
        let refs: Vec<&str> = self.cached_cand_names.iter().map(String::as_str).collect();
        find_base_viewhands(&refs, stock).map(str::to_string)
    }

    /// Finds the best XAnim on `bundle` (respecting user overrides) for a live FPS action phase.
    pub(super) fn find_action_anim(&self, bundle: &WeaponBundle, phase: FpvAnimPhase, empty_clip: bool) -> Option<(String, String)> {
        let all_slots: Vec<(String, String)> = bundle
            .anims
            .iter()
            .map(|a| {
                let eff = self
                    .overrides
                    .anim_overrides
                    .get(&a.slot)
                    .cloned()
                    .unwrap_or_else(|| a.anim_name.clone());
                (a.slot.clone(), eff)
            })
            .collect();
        let find_by_anim_suffix = |suffixes: &[&str]| -> Option<(String, String)> {
            for suf in suffixes {
                if let Some(hit) = all_slots.iter().find(|(_, an)| {
                    let lc = an.trim_start_matches(',').to_ascii_lowercase();
                    lc.ends_with(suf) || lc.contains(suf)
                }) {
                    return Some(hit.clone());
                }
            }
            None
        };
        let find_by_slot = |slot_keys: &[&str]| -> Option<(String, String)> {
            for key in slot_keys {
                if let Some(hit) = all_slots.iter().find(|(sl, _)| sl.eq_ignore_ascii_case(key)) {
                    return Some(hit.clone());
                }
            }
            None
        };
        match phase {
            FpvAnimPhase::Idle => find_by_anim_suffix(&["_idle"])
                .or_else(|| find_by_slot(&["WEAP_ANIM_IDLE", "WEAP_ANIM_EMPTY_IDLE"])),
            FpvAnimPhase::Raise => find_by_anim_suffix(&["_first_raise", "_pullout_first", "_pullout", "_raise"])
                .or_else(|| find_by_slot(&["WEAP_ANIM_FIRST_RAISE", "WEAP_ANIM_RAISE"])),
            FpvAnimPhase::Fire => {
                if self.sim.ads_blend > 0.5 {
                    find_by_anim_suffix(&["_fire_ads", "_ads_fire", "_fire", "_lastshot"])
                } else {
                    find_by_anim_suffix(&["_fire", "_lastshot"])
                }
                .or_else(|| find_by_slot(&["WEAP_ANIM_FIRE"]))
            }
            FpvAnimPhase::Reload => {
                if empty_clip {
                    find_by_anim_suffix(&["_reload_empty", "_reload"])
                } else {
                    find_by_anim_suffix(&["_reload"])
                }
                .or_else(|| find_by_slot(&["WEAP_ANIM_RELOAD", "WEAP_ANIM_RELOAD_EMPTY"]))
            }
            FpvAnimPhase::SprintIn => find_by_anim_suffix(&["_sprint_in"])
                .or_else(|| find_by_slot(&["WEAP_ANIM_SPRINT_IN"])),
            FpvAnimPhase::SprintLoop => find_by_anim_suffix(&["_sprint_loop"])
                .or_else(|| find_by_slot(&["WEAP_ANIM_SPRINT_LOOP"])),
            FpvAnimPhase::SprintOut => find_by_anim_suffix(&["_sprint_out"])
                .or_else(|| find_by_slot(&["WEAP_ANIM_SPRINT_OUT"])),
            FpvAnimPhase::AdsUp => find_by_anim_suffix(&["_ads_up"])
                .or_else(|| find_by_slot(&["WEAP_ANIM_ADS_UP"])),
            FpvAnimPhase::Melee => find_by_anim_suffix(&["_melee", "_stab", "_swipe", "_slice"])
                .or_else(|| find_by_slot(&["WEAP_ANIM_MELEE"])),
            FpvAnimPhase::Inspect => find_by_anim_suffix(&["_inspect"]),
        }
    }

    /// Triggers a live FPS animation phase (e.g. Fire, Reload, Sprint, Raise, Inspect).
    pub(super) fn trigger_fpv_anim(&mut self, phase: FpvAnimPhase) {
        let Some(bundle) = self.current_bundle().cloned() else { return };
        let empty = self.sim.ammo == 0;
        let Some((slot, anim_name)) = self.find_action_anim(&bundle, phase, empty) else {
            return;
        };
        let looping = matches!(phase, FpvAnimPhase::Idle | FpvAnimPhase::SprintLoop);
        self.fpv_phase = phase;
        self.active_slot = Some(slot);
        self.active_anim_name = Some(anim_name);
        self.anim_frame = 0.0;
        self.anim_playing = true;
        self.anim_looping = looping;
    }
}

impl WeaponState {
    pub(super) fn is_busy(&self) -> bool {
        self.rx.is_some() || self.export_rx.is_some()
    }

    pub(super) fn reset(&mut self) {
        self.catalog = None;
        self.for_root = None;
        self.applied = None;
        self.visible.clear();
        self.selected = None;
        self.selected_weapon_name = None;
        self.rx = None;
        self.export_rx = None;
        self.message = None;
        self.scan_error = None;
        self.last_report = None;
        self.rig = None;
        self.rig_key = None;
        self.rig_error = None;
        self.uploaded = false;
        self.last_pose_key = None;
        self.tex_requested.clear();
        self.images_ptr = 0;
        self.cached_cands.clear();
        self.cached_cand_names.clear();
        self.cached_cands_key = None;
        self.auto_scan_for_root = None;
        self.user_cleared_hands = false;
        self.fpv_kin.reset();
        self.fp_vel_z = 0.0;
        self.fp_z_offset = 0.0;
        self.auto_fire_timer = 0.0;
    }

    pub(super) fn invalidate_rig(&mut self) {
        self.rig_key = None;
        self.uploaded = false;
        self.last_pose_key = None;
    }

    pub(super) fn current_bundle(&self) -> Option<&WeaponBundle> {
        let cat = self.catalog.as_ref()?;
        cat.weapons.get(self.selected?)
    }

    pub(super) fn effective_anim_name(&self, bundle: &WeaponBundle, slot: &str) -> Option<String> {
        self.overrides
            .anim_overrides
            .get(slot)
            .cloned()
            .or_else(|| bundle.anims.iter().find(|a| a.slot == slot).map(|a| a.anim_name.clone()))
    }

    pub(super) fn select_weapon(&mut self, idx: usize) {
        let Some(bundle) = self.catalog.as_ref().and_then(|c| c.weapons.get(idx)).cloned() else { return };
        self.selected = Some(idx);
        if self.selected_weapon_name.as_deref() == Some(bundle.name.as_str()) {
            return;
        }
        self.selected_weapon_name = Some(bundle.name.clone());
        self.stats = if bundle.record.is_empty() {
            self.catalog
                .as_ref()
                .and_then(|c| c.stats_by_weapon.get(&bundle.name.to_ascii_lowercase()))
                .cloned()
                .unwrap_or_default()
        } else {
            WeaponStats::decode(&bundle.record)
        };
        self.overrides = WeaponRigOverrides {
            weapon: bundle.name.clone(),
            viewhands_override: bundle
                .hand_model
                .as_deref()
                .filter(|h| is_viewhands_name(h))
                .map(str::to_string),
            hidden_tags: bundle.hide_tags.iter().cloned().collect(),
            ..Default::default()
        };
        // Auto-enable all CoDOL 3.19 declared default modular weapon attachments.
        self.active_attachments = bundle
            .attachments
            .iter()
            .filter(|a| a.is_default)
            .map(|a| format!("{}:{}", a.group, a.item))
            .collect();
        // Auto-enable the weapon's built-in CoDOL 3.19 detail-map skin (e.g. ak47rainbow_mp -> weapon_detail_170).
        self.active_detail_camo = bundle.detail_camos.iter().find(|c| c.is_default).cloned();
        self.user_cleared_hands = false;
        self.sim.reset(&self.stats);
        self.fpv_phase = FpvAnimPhase::Idle;
        self.was_sprinting = false;
        self.was_ads = false;
        self.active_slot = bundle.anims.iter().find(|a| a.slot.contains("IDLE")).or_else(|| bundle.anims.first()).map(|a| a.slot.clone());
        self.active_anim_name = self.active_slot.as_deref().and_then(|s| self.effective_anim_name(&bundle, s));
        self.anim_frame = 0.0;
        self.anim_playing = true;
        self.anim_looping = true;
        // Play authentic weapon equip / raise animation when selecting a weapon in FP mode.
        if self.camera_mode == WeaponCameraMode::FirstPerson {
            self.trigger_fpv_anim(FpvAnimPhase::Raise);
        }
        self.selected_bone = None;
        self.viewmodel_override = None;
        self.rig_error = None;
        self.invalidate_rig();
    }

    pub(super) fn reset_camera_for_mode(&mut self) {
        self.fp_vel_z = 0.0;
        self.fp_z_offset = 0.0;
        self.fpv_kin.reset();
        match self.camera_mode {
            WeaponCameraMode::FirstPerson => {
                // CoD viewmodel space: +X forward, +Z up; eye at origin looking downrange.
                self.camera.target = Vec3::new(24.0, 0.0, 0.0);
                self.camera.yaw = std::f32::consts::PI;
                self.camera.pitch = 0.0;
                self.camera.dist = 24.0;
                self.camera.radius = 800.0;
            }
            WeaponCameraMode::Orbit => {
                if let Some(rig) = &self.rig {
                    if let Some((lo, hi)) = rig.base_model.bounds() {
                        self.camera.fit(lo, hi);
                        return;
                    }
                }
                self.camera = Camera::default();
            }
        }
    }
}

/// Composes weapon viewmodel + optional modular attachments + optional viewhands + procedural 3D backdrop into one GPU-ready rig.
pub(super) fn compose_rig(
    weapon_load: PreviewLoad,
    weapon_name: String,
    part_loads: Vec<(String, String, String, PreviewLoad)>,
    hands_load: Option<(String, PreviewLoad)>,
    backdrop: WeaponBackdrop,
) -> ComposedRig {
    let mut surfaces = Vec::new();
    let mut surface_tex = Vec::new();
    let mut surface_states = Vec::new();
    let mut surface_env = Vec::new();
    let mut weapon_weights = Vec::new();
    let mut hands_weights = Vec::new();

    // 1. Optional procedural 3D background first (unskinned, two-sided unlit vertex-colored room).
    let mut backdrop_verts = 0usize;
    if let Some((bg_model, bg_tex)) = weapon_def::generate_weapon_backdrop(backdrop) {
        let bg_state = Some(MaterialState { cull: 1, technique: 4, ..MaterialState::default() });
        for (s, t) in bg_model.surfaces.into_iter().zip(bg_tex) {
            backdrop_verts += 1;
            surfaces.push(s);
            surface_tex.push(t);
            surface_states.push(bg_state);
            surface_env.push(None);
        }
    }

    // 2. Primary weapon viewmodel surfaces.
    let weapon_bind = pose::bind_pose(&weapon_load.skel);
    for ((s, t), (st, env)) in weapon_load
        .model
        .surfaces
        .into_iter()
        .zip(weapon_load.tex)
        .zip(weapon_load.states.into_iter().zip(weapon_load.env))
    {
        surfaces.push(s);
        surface_tex.push(t);
        surface_states.push(st);
        surface_env.push(env);
    }
    let weapon_surface_end = surfaces.len();
    weapon_weights.extend(weapon_load.weights);

    // 2b. Attached CoDOL 3.19 modular weapon sub-models (barrels, stocks, mags, grips, optics).
    let mut attached_parts = Vec::with_capacity(part_loads.len());
    for (item, model_name, tag, pl) in part_loads {
        let p_start = surfaces.len();
        let p_bind = pose::bind_pose(&pl.skel);
        for ((s, t), (st, env)) in pl
            .model
            .surfaces
            .into_iter()
            .zip(pl.tex)
            .zip(pl.states.into_iter().zip(pl.env))
        {
            surfaces.push(s);
            surface_tex.push(t);
            surface_states.push(st);
            surface_env.push(env);
        }
        let p_end = surfaces.len();
        let _ = (item, model_name);
        attached_parts.push(AttachedPartRig {
            tag,
            surface_range: p_start..p_end,
            weights: pl.weights,
            skel: pl.skel,
            bind: p_bind,
        });
    }

    // 3. Optional attached viewhands surfaces + bone compatibility metric.
    let (hands_skel, hands_bind, hands_base_verts, bone_match, attach_mode) = match hands_load {
        Some((_hname, hl)) => {
            let start_idx = surfaces.len();
            let hbind = pose::bind_pose(&hl.skel);
            let hset: HashSet<String> = hl.skel.names.iter().map(|n| n.to_ascii_lowercase()).collect();
            let matched = weapon_load.skel.names.iter().filter(|n| hset.contains(&n.to_ascii_lowercase())).count();
            let total = weapon_load.skel.names.len();
            let attach_mode = if matched >= 4 && matched * 2 >= total.max(1) {
                AttachMode::SharedRig(matched, total)
            } else {
                const MOUNT_TAGS: &[&str] = &["tag_weapon", "tag_weapon_right", "j_gun", "tag_weapon_left"];
                MOUNT_TAGS
                    .iter()
                    .find_map(|tag| {
                        let hi = pose::bone_index(&hl.skel, tag)?;
                        let wi = pose::bone_index(&weapon_load.skel, tag)
                            .or_else(|| pose::bone_index(&weapon_load.skel, "j_gun"))
                            .or_else(|| pose::bone_index(&weapon_load.skel, "tag_weapon"))?;
                        Some(AttachMode::MountedBone {
                            tag: (*tag).to_string(),
                            hand_idx: hi,
                            weapon_idx: wi,
                        })
                    })
                    .unwrap_or(AttachMode::RootFallback)
            };
            for ((s, t), (st, env)) in hl
                .model
                .surfaces
                .into_iter()
                .zip(hl.tex)
                .zip(hl.states.into_iter().zip(hl.env))
            {
                surfaces.push(s);
                surface_tex.push(t);
                surface_states.push(st);
                surface_env.push(env);
            }
            hands_weights.extend(hl.weights);
            (Some(hl.skel), hbind, Some(start_idx), (matched, total), attach_mode)
        }
        None => (None, Vec::new(), None, (weapon_load.skel.names.len(), weapon_load.skel.names.len()), AttachMode::WeaponOnly),
    };

    let surface_visible = vec![true; surfaces.len()];
    let base_model = Model { name: weapon_name.clone(), surfaces };
    let posed_model = base_model.clone();
    ComposedRig {
        base_model,
        posed_model,
        weapon_surface_end,
        weapon_weights,
        weapon_skel: weapon_load.skel,
        weapon_bind,
        attached_parts,
        hands_base_verts,
        hands_weights,
        hands_skel,
        hands_bind,
        surface_tex,
        surface_states,
        surface_env,
        surface_visible,
        backdrop_verts,
        bone_match,
        attach_mode,
        last_bones: Vec::new(),
    }
}

fn skin_surface_range(
    posed_model: &mut Model,
    base_model: &Model,
    weights: &[Vec<Vec<(u32, f32)>>],
    bind: &[pose::Xform],
    bones: &[pose::Xform],
    kick_xf: pose::Xform,
    range: std::ops::Range<usize>,
    hidden_bones: &[bool],
) {
    let skin_mats: Vec<pose::Xform> = bind.iter().zip(bones).map(|(b, p)| kick_xf.then(p.then(b.inverse()))).collect();
    let collapse_pt: [f32; 3] = kick_xf.pos.into();
    let start = range.start;
    for s_idx in range {
        let local_i = s_idx - start;
        let (Some(o), Some(s), Some(ws)) = (
            posed_model.surfaces.get_mut(s_idx),
            base_model.surfaces.get(s_idx),
            weights.get(local_i),
        ) else {
            continue;
        };
        for ((ov, v), w) in o.vertices.iter_mut().zip(&s.vertices).zip(ws) {
            if w.is_empty() {
                ov.pos = kick_xf.apply(Vec3::from(v.pos)).into();
                ov.normal = (kick_xf.rot * Vec3::from(v.normal)).normalize_or_zero().into();
                continue;
            }
            if !hidden_bones.is_empty()
                && w.iter().any(|&(bone, wt)| wt > 0.01 && hidden_bones.get(bone as usize).copied().unwrap_or(false))
            {
                ov.pos = collapse_pt;
                ov.normal = [0.0, 0.0, 1.0];
                continue;
            }
            let (p, nrm) = (Vec3::from(v.pos), Vec3::from(v.normal));
            let (mut np, mut nn) = (Vec3::ZERO, Vec3::ZERO);
            for &(bone, weight) in w {
                let m = skin_mats.get(bone as usize).copied().unwrap_or(kick_xf);
                np += m.apply(p) * weight;
                nn += (m.rot * nrm) * weight;
            }
            ov.pos = np.into();
            ov.normal = nn.normalize_or_zero().into();
        }
    }
}

fn apply_rig_pose(
    rig: &mut ComposedRig,
    anim: Option<&Animation>,
    ads_anim: Option<&Animation>,
    frame: f32,
    sim: &WeaponSim,
    stats: &WeaponStats,
    fpv_kin: &crate::fpv_sim::FpvKinematics,
    offset: [f32; 3],
    hidden_tags: &std::collections::BTreeSet<String>,
    custom_camo: &crate::weapon_camo::CustomCamoState,
    fp_mode: bool,
    fp_pov: Option<(Vec3, f32, f32)>,
) {
    let tag_ads_xf = if fp_mode && sim.ads_blend > 1e-4 {
        ads_anim.and_then(|a| pose::sample_tag_ads(a, sim.ads_blend))
    } else {
        None
    };
    let base_pov = fpv_kin.local_placement(sim, stats, offset, tag_ads_xf, fp_mode);
    // In first-person POV mode, move and rotate the viewmodel + viewhands with the player's eye
    // so WASD walking and mouse-locked aiming keep the weapon glued to the player's POV.
    // Note: `Camera::axes()` defines `dir` from target->eye with `z = +sin(pitch)`, so camera
    // forward is `-dir` (`z = -sin(pitch)`), which matches right-handed `+Y` rotation by `+look_pitch`.
    let pov_xf = if let Some((eye_pos, look_yaw, look_pitch)) = fp_pov {
        let look_rot = Quat::from_rotation_z(look_yaw) * Quat::from_rotation_y(look_pitch);
        pose::Xform { rot: look_rot, pos: eye_pos }.then(base_pov)
    } else {
        base_pov
    };

    // Pose viewhands first so mounted weapons attach directly to hands' `tag_weapon` (matching CoD DObj).
    let h_bones = rig.hands_skel.as_ref().map(|h_skel| match anim {
        Some(a) => pose::pose(h_skel, a, frame),
        None => rig.hands_bind.clone(),
    });
    let w_bones = match anim {
        Some(a) => pose::pose(&rig.weapon_skel, a, frame),
        None => rig.weapon_bind.clone(),
    };

    // Align the entire DObj to `tag_view` (CoD's camera-eye bone) so `tag_view` sits at eye origin (0,0,0)
    // looking down +X — exactly as the retail engine computes `view_world.inverse()`.
    let tag_view_xf = rig
        .hands_skel
        .as_ref()
        .and_then(|hs| h_bones.as_deref().and_then(|hb| pose::bone_world_xform(hs, hb, "tag_view")))
        .or_else(|| pose::bone_world_xform(&rig.weapon_skel, &w_bones, "tag_view"));
    let rig_root_xf = match tag_view_xf {
        Some(tv) => pov_xf.then(tv.inverse()),
        None => pov_xf,
    };

    // In CoD's DObj hierarchy:
    // - If both hands and weapon share the same mount bone (e.g. `tag_weapon`), `pose::pose` already
    //   evaluated `tag_weapon` on both skeletons, so snap weapon's `tag_weapon` onto hands' `tag_weapon`
    //   via `h_mount * w_mount^-1` to prevent double-transforming the gun offset.
    // - If weapon's mount bone is a child of `tag_weapon` (e.g. `j_gun` under hands' `tag_weapon`),
    //   concatenate `rig_root_xf * h_mount` directly so `j_gun` animates in `tag_weapon` space.
    let weapon_attach_xf = match (&rig.attach_mode, &h_bones) {
        (AttachMode::MountedBone { tag, hand_idx, weapon_idx }, Some(hb)) => {
            if let Some(&h_mount) = hb.get(*hand_idx) {
                let same_bone = rig
                    .weapon_skel
                    .names
                    .get(*weapon_idx)
                    .is_some_and(|n| n.eq_ignore_ascii_case(tag));
                if same_bone && let Some(&w_mount) = w_bones.get(*weapon_idx) {
                    rig_root_xf.then(h_mount).then(w_mount.inverse())
                } else {
                    rig_root_xf.then(h_mount)
                }
            } else {
                rig_root_xf
            }
        }
        _ => rig_root_xf,
    };

    let w_hide = crate::dobj::HidePartBits::from_tag_names(&rig.weapon_skel, hidden_tags);
    let w_hidden: Vec<bool> = if w_hide.is_empty() {
        Vec::new()
    } else {
        (0..rig.weapon_skel.names.len()).map(|i| w_hide.is_hidden(i)).collect()
    };
    let w_start = rig.backdrop_verts;
    let w_end = rig.weapon_surface_end;
    skin_surface_range(&mut rig.posed_model, &rig.base_model, &rig.weapon_weights, &rig.weapon_bind, &w_bones, weapon_attach_xf, w_start..w_end, &w_hidden);

    // Skin each attached modular CoDOL 3.19 sub-model onto its parent bone tag on the weapon (or hands).
    for part in &rig.attached_parts {
        let p_bones = match anim {
            Some(a) => pose::pose(&part.skel, a, frame),
            None => part.bind.clone(),
        };
        let parent_xf = pose::bone_world_xform(&rig.weapon_skel, &w_bones, &part.tag)
            .map(|b| weapon_attach_xf.then(b))
            .or_else(|| {
                rig.hands_skel
                    .as_ref()
                    .and_then(|hs| h_bones.as_deref().and_then(|hb| pose::bone_world_xform(hs, hb, &part.tag)))
                    .map(|b| rig_root_xf.then(b))
            })
            .unwrap_or(weapon_attach_xf);
        let part_attach_xf = if let Some(p_idx) = pose::bone_index(&part.skel, &part.tag)
            && let Some(&pb) = p_bones.get(p_idx)
        {
            parent_xf.then(pb.inverse())
        } else {
            parent_xf
        };
        skin_surface_range(
            &mut rig.posed_model,
            &rig.base_model,
            &part.weights,
            &part.bind,
            &p_bones,
            part_attach_xf,
            part.surface_range.clone(),
            &[],
        );
    }

    let camo_end = rig.hands_base_verts.unwrap_or(rig.base_model.surfaces.len());
    // Apply live Custom Camo UV tiling / scrolling / hue-cycle / pulse tint to selected weapon surfaces.
    if custom_camo.enabled {
        let uv_ofs = custom_camo.live_uv_offset(sim.time);
        let uv_scale = custom_camo.uv_scale.max(0.05);
        let col = custom_camo.live_color(sim.time);
        for s_idx in w_start..camo_end {
            let local_s = s_idx - w_start;
            let selected = custom_camo.surface_mask.get(local_s).copied().unwrap_or(true);
            let (Some(o), Some(b)) = (rig.posed_model.surfaces.get_mut(s_idx), rig.base_model.surfaces.get(s_idx)) else {
                continue;
            };
            if selected {
                for (ov, bv) in o.vertices.iter_mut().zip(&b.vertices) {
                    ov.uv = [bv.uv[0] * uv_scale + uv_ofs[0], bv.uv[1] * uv_scale + uv_ofs[1]];
                    ov.color = col;
                }
            } else {
                for (ov, bv) in o.vertices.iter_mut().zip(&b.vertices) {
                    ov.uv = bv.uv;
                    ov.color = bv.color;
                }
            }
        }
    } else {
        for s_idx in w_start..camo_end {
            if let (Some(o), Some(b)) = (rig.posed_model.surfaces.get_mut(s_idx), rig.base_model.surfaces.get(s_idx)) {
                for (ov, bv) in o.vertices.iter_mut().zip(&b.vertices) {
                    ov.uv = bv.uv;
                    ov.color = bv.color;
                }
            }
        }
    }

    if let (Some(h_start), Some(hb)) = (rig.hands_base_verts, h_bones.as_deref()) {
        let total = rig.base_model.surfaces.len();
        skin_surface_range(&mut rig.posed_model, &rig.base_model, &rig.hands_weights, &rig.hands_bind, hb, rig_root_xf, h_start..total, &[]);
    }

    rig.last_bones = w_bones.into_iter().map(|b| weapon_attach_xf.then(b)).collect();
}

impl App {
    pub(super) fn start_weapon_scan(&mut self) {
        let Some(root) = self.root.clone() else { return };
        if self.weapons.rx.is_some() {
            return;
        }
        let progress = Arc::clone(&self.weapons.progress);
        progress.0.store(0, Ordering::Relaxed);
        progress.1.store(0, Ordering::Relaxed);
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        self.weapons.rx = Some(rx);
        self.weapons.for_root = Some(root.clone());
        self.weapons.message = None;
        self.weapons.scan_error = None;
        self.weapons.catalog = None;
        self.weapons.applied = None;
        self.weapons.selected = None;
        let job = self.jobs.start("Loading weapons");
        job.bind_atomics(Arc::clone(&progress));
        std::thread::spawn(move || {
            let _job = job;
            let tx_batch = tx.clone();
            let ctx_batch = ctx.clone();
            let res = weapon::collect_weapons_with(&root, Some(&progress), &|game, ws, als| {
                let _ = tx_batch.send(WeaponScanMsg::Batch {
                    game,
                    weapons: ws.to_vec(),
                    sound_aliases: als.to_vec(),
                });
                ctx_batch.request_repaint();
            })
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(WeaponScanMsg::Done(res));
            ctx.request_repaint();
        });
    }

    pub(super) fn poll_weapons(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.weapons.rx {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
            let mut msgs = Vec::new();
            let mut disconnected = false;
            loop {
                match rx.try_recv() {
                    Ok(m) => msgs.push(m),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            let mut saw_done = false;
            for msg in msgs {
                if matches!(msg, WeaponScanMsg::Done(_)) {
                    saw_done = true;
                }
                match msg {
                    WeaponScanMsg::Batch { game, weapons, sound_aliases } => {
                        let sel_name = self.weapons.selected_weapon_name.clone();
                        let mut cat = self
                            .weapons
                            .catalog
                            .take()
                            .map(|arc| {
                                Arc::try_unwrap(arc).unwrap_or_else(|a| WeaponCatalog {
                                    game: a.game,
                                    weapons: a.weapons.clone(),
                                    stats_by_weapon: a.stats_by_weapon.clone(),
                                    sound_aliases: a.sound_aliases.clone(),
                                    localize: a.localize.clone(),
                                    zones_read: a.zones_read,
                                })
                            })
                            .unwrap_or_else(|| WeaponCatalog { game: Some(game), ..Default::default() });
                        cat.game = Some(game);
                        cat.weapons.extend(weapons);
                        cat.sound_aliases.extend(sound_aliases);
                        cat.weapons.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
                        self.weapons.selected = sel_name.and_then(|name| cat.weapons.iter().position(|w| w.name == name));
                        self.weapons.catalog = Some(Arc::new(cat));
                        self.weapons.applied = None;
                    }
                    WeaponScanMsg::Done(res) => {
                        self.weapons.rx = None;
                        match res {
                            Ok(cat) => {
                                let sel_name = self.weapons.selected_weapon_name.clone();
                                self.weapons.message = Some(format!(
                                    "{}: {} weapons, {} sound aliases ({} zones)",
                                    cat.game.map_or("Game", |g| g.label()),
                                    cat.weapons.len(),
                                    cat.sound_aliases.len(),
                                    cat.zones_read
                                ));
                                self.weapons.selected = sel_name.and_then(|name| cat.weapons.iter().position(|w| w.name == name));
                                self.weapons.catalog = Some(Arc::new(cat));
                                self.weapons.applied = None;
                                self.weapons.scan_error = None;
                                if let Some(idx) = self.weapons.selected {
                                    self.weapons.select_weapon(idx);
                                    if self.weapons.stats.attrs.is_empty()
                                        && let Some(bundle) = self.weapons.current_bundle()
                                        && let Some(st) = self.weapons.catalog.as_ref().and_then(|c| c.stats_by_weapon.get(&bundle.name.to_ascii_lowercase()))
                                    {
                                        self.weapons.stats = st.clone();
                                    }
                                }
                            }
                            Err(e) => {
                                self.weapons.scan_error = Some(e.clone());
                                self.weapons.message = Some(e);
                            }
                        }
                    }
                }
            }
            if disconnected && !saw_done {
                self.weapons.rx = None;
                let msg = "Weapon scan worker ended unexpectedly.".to_string();
                self.weapons.scan_error = Some(msg.clone());
                self.weapons.message = Some(msg);
            }
        }
        if let Some(rx) = &self.weapons.export_rx {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
            match rx.try_recv() {
                Ok(res) => {
                    self.weapons.export_rx = None;
                    match res {
                        Ok((r, dir)) => {
                            let msg = format!(
                                "Exported {}: {} models, {} anims, {} sounds ({} missing), {} files -> {}",
                                r.weapon,
                                r.models_exported,
                                r.anims_exported,
                                r.sounds_exported,
                                r.sounds_missing.len(),
                                r.files_written.len(),
                                dir.display()
                            );
                            self.weapons.message = Some(msg.clone());
                            self.weapons.last_report = Some(WeaponReport::Ok(msg, Some(dir)));
                        }
                        Err(e) => {
                            self.weapons.message = Some(e.clone());
                            self.weapons.last_report = Some(WeaponReport::Err(e));
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.weapons.export_rx = None;
                    let msg = "Weapon export worker ended unexpectedly.".to_string();
                    self.weapons.message = Some(msg.clone());
                    self.weapons.last_report = Some(WeaponReport::Err(msg));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
    }

    fn refilter_weapons(&mut self) {
        let Some(cat) = &self.weapons.catalog else {
            self.weapons.visible.clear();
            return;
        };
        let prefs = self.settings.list_prefs(crate::settings::TabId::Weapons).clone();
        let key = (self.weapons.filter.clone(), prefs.sort, prefs.dir, cat.weapons.len());
        if self.weapons.applied.as_ref() == Some(&key) {
            return;
        }
        let words: Vec<String> = self.weapons.filter.split_whitespace().map(str::to_lowercase).collect();
        let mut visible: Vec<usize> = cat
            .weapons
            .iter()
            .enumerate()
            .filter(|(_, w)| {
                let n = w.name.to_lowercase();
                let d = cat.display_text(&w.display_name).to_lowercase();
                words.iter().all(|word| n.contains(word.as_str()) || d.contains(word.as_str()))
            })
            .map(|(i, _)| i)
            .collect();
        crate::app::assetlist::sort_indices(
            &mut visible,
            |i| crate::app::assetlist::SortVal::Name(cat.weapons.get(i).map(|w| w.name.to_lowercase()).unwrap_or_default()),
            &prefs,
        );
        self.weapons.visible = visible;
        self.weapons.applied = Some(key);
    }

    pub(super) fn export_selected_weapon(&mut self) {
        let (Some(root), Some(cat), Some(sel)) = (self.root.clone(), self.weapons.catalog.clone(), self.weapons.selected) else { return };
        let Some(mut bundle) = cat.weapons.get(sel).cloned() else { return };
        let Some(base) = rfd::FileDialog::new().set_title("Export weapon (a folder named after the weapon is created inside)").pick_folder() else { return };
        // Apply unlocked XAnim slot overrides to the exported weapon bundle copy.
        for (slot, anim_name) in &self.weapons.overrides.anim_overrides {
            if let Some(existing) = bundle.anims.iter_mut().find(|a| a.slot == *slot) {
                existing.anim_name = anim_name.clone();
            } else {
                bundle.anims.push(crate::zone::iw_assets::WeaponSlotAnim {
                    slot: slot.clone(),
                    anim_name: anim_name.clone(),
                });
            }
        }
        let dir = weapon::weapon_dir(&base, &bundle);
        let mut opts = self.weapons.opts.clone();
        opts.with_hands = self.weapons.overrides.viewhands_override.clone();
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        self.weapons.export_rx = Some(rx);
        self.weapons.last_report = Some(WeaponReport::Busy(format!("Exporting {}…", bundle.name)));
        let job = self.jobs.start(format!("Exporting weapon: {}", bundle.name));
        std::thread::spawn(move || {
            let _job = job;
            let res = weapon::export_weapon(&root, &bundle, &cat.sound_aliases, &dir, &opts)
                .map(|r| (r, dir))
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(res);
            ctx.request_repaint();
        });
    }
}

fn detail_camo_tex_key(base_color: &str, detail_image: &str, scale: [f32; 2]) -> String {
    format!(
        "__codol_detail__|{}|{}|{:.3}|{:.3}",
        base_color.to_ascii_lowercase(),
        detail_image.to_ascii_lowercase(),
        scale[0],
        scale[1]
    )
}

fn parse_detail_camo_tex_key(key: &str) -> Option<(&str, &str, [f32; 2])> {
    let rest = key.strip_prefix("__codol_detail__|")?;
    let mut parts = rest.split('|');
    let base = parts.next()?;
    let detail = parts.next()?;
    let su = parts.next()?.parse::<f32>().ok()?;
    let sv = parts.next()?.parse::<f32>().ok()?;
    Some((base, detail, [su, sv]))
}

fn is_placeholder_model(name: &str) -> bool {
    let lc = name.trim().trim_start_matches(',').to_ascii_lowercase();
    lc.is_empty()
        || matches!(lc.as_str(), "tag_origin" | "void" | "fx" | "defaultweapon" | "none")
        || lc.ends_with("_clip")
        || lc.ends_with("_mag")
        || lc.ends_with("_magazine")
        || lc.ends_with("_bullet")
        || lc.ends_with("_shell")
        || lc.ends_with("_casing")
        || lc.ends_with("_projectile")
        || lc.contains("_clip_")
        || lc.contains("_mag_")
}

fn is_knife_model_name(name: &str) -> bool {
    let lc = name.trim().trim_start_matches(',').to_ascii_lowercase();
    lc.contains("knife")
}

/// Converts CoD's 4:3 horizontal `cg_fov` (e.g. `65°` default) to vertical `fov_y` degrees
/// using CoD's Hor+ scaling (`tan(fov_y/2) = tan(cg_fov/2) * (3/4)`).
fn cod_fov_to_vertical_deg(cg_fov_deg: f32) -> f32 {
    let half_x = (cg_fov_deg.clamp(20.0, 120.0) * 0.5).to_radians();
    (2.0 * (half_x.tan() * 0.75).atan()).to_degrees()
}

/// Resolves the best renderable first-person model name for `bundle` against `cands`:
/// 1. Explicit `override_name` if chosen by the user.
/// 2. First non-placeholder model in `bundle.viewmodels` that exists in `cands`.
/// 3. Heuristic `viewmodel_*` match against `cands` derived from `bundle.name` (e.g. `cheytac_mp` -> `viewmodel_cheytac`)
///    or `bundle.anims` (e.g. `viewmodel_cheytac_idle` -> `viewmodel_cheytac`), BEFORE falling back to 3rd-person `worldmodels`.
/// 4. First non-placeholder model in `bundle.worldmodels` or `weapon_<stem>` only if no first-person `viewmodel_*` exists.
/// 5. Non-knife `bundle.extra_models` only as a last resort.
fn resolve_weapon_model_name(
    bundle: &WeaponBundle,
    override_name: Option<&str>,
    cands: &[crate::modeltab::PreviewModel],
) -> Option<String> {
    if let Some(ov) = override_name.filter(|s| !s.trim().is_empty()) {
        return Some(ov.to_string());
    }
    let weapon_is_knife = is_knife_model_name(&bundle.name) || bundle.name.to_ascii_lowercase().contains("melee");
    let has_cand = |name: &str| {
        let clean = name.trim_start_matches(',');
        cands.iter().find(|c| c.name.trim_start_matches(',').eq_ignore_ascii_case(clean)).map(|c| c.name.clone())
    };

    if !cands.is_empty() {
        // 1. Primary first-person viewmodel declared on the weapon (preferring CoDOL `*_vmgun` and
        //    classic `viewmodel_*` before other declared `bundle.viewmodels`).
        for prefer_fp_name in [true, false] {
            for name in &bundle.viewmodels {
                let lc = name.trim_start_matches(',').to_ascii_lowercase();
                let is_fp_name = lc.starts_with("viewmodel_") || lc.ends_with("_vmgun") || lc.contains("_vmgun");
                if prefer_fp_name && !is_fp_name {
                    continue;
                }
                if !is_placeholder_model(name)
                    && !is_viewhands_name(name)
                    && (weapon_is_knife || !is_knife_model_name(name))
                    && let Some(matched) = has_cand(name)
                {
                    return Some(matched);
                }
            }
        }

        // 2. Derive first-person `viewmodel_*` from weapon asset name (and optional `base_weapon` parent).
        let base = bundle.name.to_ascii_lowercase();
        let parent_base = bundle.base_weapon.as_deref().map(str::to_ascii_lowercase);
        let mut stems: Vec<&str> = [
            base.as_str(),
            base.strip_suffix("_mp").unwrap_or(&base),
            base.split('_').next().unwrap_or(&base),
        ]
        .into_iter()
        .filter(|s| s.len() >= 2)
        .collect();
        if let Some(pb) = parent_base.as_deref() {
            for s in [pb, pb.strip_suffix("_mp").unwrap_or(pb), pb.split('_').next().unwrap_or(pb)] {
                if s.len() >= 2 && !stems.contains(&s) {
                    stems.push(s);
                }
            }
        }
        for stem in &stems {
            if let Some(matched) = has_cand(&format!("viewmodel_{stem}")) {
                return Some(matched);
            }
        }
        for stem in &stems {
            let vm_pref = format!("viewmodel_{stem}_");
            if let Some(matched) = cands.iter().find(|c| {
                let cl = c.name.trim_start_matches(',').to_ascii_lowercase();
                cl.starts_with(&vm_pref) && !is_viewhands_name(&cl) && !is_placeholder_model(&cl) && (weapon_is_knife || !is_knife_model_name(&cl))
            }) {
                return Some(matched.name.clone());
            }
        }

        // 3. Derive first-person `viewmodel_*` from primary animations (e.g. `viewmodel_cheytac_idle` -> `viewmodel_cheytac`).
        const ANIM_SUFFIXES: &[&str] = &[
            "_idle", "_fire", "_reload", "_reload_empty", "_first_raise", "_raise", "_drop",
            "_ads_up", "_ads_down", "_sprint_in", "_sprint_loop", "_sprint_out", "_pullout", "_putaway",
        ];
        for a in &bundle.anims {
            let lc = a.anim_name.trim_start_matches(',').to_ascii_lowercase();
            if !weapon_is_knife && is_knife_model_name(&lc) {
                continue;
            }
            for suf in ANIM_SUFFIXES {
                if let Some(stem) = lc.strip_suffix(suf)
                    && stem.starts_with("viewmodel_")
                {
                    if let Some(matched) = has_cand(stem) {
                        return Some(matched);
                    }
                    let prefix = format!("{stem}_");
                    if let Some(matched) = cands.iter().find(|c| {
                        let cl = c.name.trim_start_matches(',').to_ascii_lowercase();
                        cl.starts_with(&prefix) && !is_viewhands_name(&cl) && !is_placeholder_model(&cl) && (weapon_is_knife || !is_knife_model_name(&cl))
                    }) {
                        return Some(matched.name.clone());
                    }
                }
            }
        }

        // 3b. Match CoDOL modular viewmodel names containing the weapon stem (e.g. `codo_vm_ak104_*`, `vm_ak104_*`).
        for stem in &stems {
            if stem.len() >= 3
                && let Some(matched) = cands.iter().find(|c| {
                    let cl = c.name.trim_start_matches(',').to_ascii_lowercase();
                    cl.contains(stem)
                        && (cl.contains("viewmodel") || cl.contains("_vm_") || cl.starts_with("vm_") || cl.contains("_body") || cl.contains("_receiver"))
                        && !is_viewhands_name(&cl)
                        && !is_placeholder_model(&cl)
                        && (weapon_is_knife || !is_knife_model_name(&cl))
                })
            {
                return Some(matched.name.clone());
            }
        }

        // 4. Only if no first-person viewmodel exists, fall back to non-viewmodel entries in `viewmodels` or `worldmodels` (`weapon_*`).
        for name in bundle.viewmodels.iter().chain(&bundle.worldmodels) {
            if !is_placeholder_model(name)
                && !is_viewhands_name(name)
                && (weapon_is_knife || !is_knife_model_name(name))
                && let Some(matched) = has_cand(name)
            {
                return Some(matched);
            }
        }
        for stem in &stems {
            if let Some(matched) = has_cand(&format!("weapon_{stem}")) {
                return Some(matched);
            }
        }

        // 5. Last resort: extra_models (excluding melee knife, clips, and viewhands).
        for (role, name) in &bundle.extra_models {
            if !weapon_is_knife && (role.to_ascii_lowercase().contains("knife") || is_knife_model_name(name)) {
                continue;
            }
            if !is_placeholder_model(name)
                && !is_viewhands_name(name)
                && let Some(matched) = has_cand(name)
            {
                return Some(matched);
            }
        }
    }

    bundle
        .viewmodels
        .iter()
        .chain(&bundle.worldmodels)
        .map(String::as_str)
        .find(|n| !is_placeholder_model(n) && !is_viewhands_name(n) && (weapon_is_knife || !is_knife_model_name(n)))
        .or_else(|| bundle.viewmodels.first().or_else(|| bundle.worldmodels.first()).map(String::as_str))
        .map(str::to_string)
}

impl App {
    fn ensure_weapon_rig(&mut self) {
        let Some(bundle) = self.weapons.current_bundle().cloned() else {
            self.weapons.rig = None;
            return;
        };
        self.weapons.refresh_candidates(&self.models);
        let Some(vm_name) = resolve_weapon_model_name(
            &bundle,
            self.weapons.viewmodel_override.as_deref(),
            &self.weapons.cached_cands,
        ) else {
            self.weapons.rig = None;
            self.weapons.rig_error = Some("Weapon has no viewmodel or worldmodel reference.".to_string());
            return;
        };
        // Default to base viewhands (or weapon stock hand model) whenever none is explicitly selected.
        if !self.weapons.user_cleared_hands
            && self.weapons.overrides.viewhands_override.is_none()
            && !self.weapons.cached_cands.is_empty()
            && let Some(default_h) = self.weapons.default_viewhands(bundle.hand_model.as_deref())
        {
            self.weapons.overrides.viewhands_override = Some(default_h);
        }
        let preview_key = self.models.preview_key();
        let cands = &self.weapons.cached_cands;
        let hands_name = self.weapons.overrides.viewhands_override.clone();
        let att_hash = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            for k in &self.weapons.active_attachments {
                k.hash(&mut h);
            }
            h.finish()
        };
        let desired_key = (vm_name.clone(), hands_name.clone(), self.weapons.backdrop, preview_key, att_hash);
        if self.weapons.rig_key.as_ref() == Some(&desired_key) {
            return;
        }
        let find_cand = |name: &str| {
            let clean = name.trim_start_matches(',');
            cands.iter().find(|c| c.name.trim_start_matches(',').eq_ignore_ascii_case(clean))
        };
        self.weapons.rig_key = Some(desired_key);
        self.weapons.uploaded = false;
        self.weapons.tex_requested.clear();
        self.weapons.rig_error = None;
        let Some(vm_cand) = find_cand(&vm_name) else {
            self.weapons.rig = None;
            let count = cands.len();
            self.weapons.rig_error = Some(if count == 0 {
                format!("Model '{vm_name}' is not indexed yet — scan rigs/models below or in Rig & Anims.")
            } else {
                format!("Model '{vm_name}' was not found in the {count} indexed models — pick another model in Rig & Anims or rebuild the index.")
            });
            return;
        };
        let vm_load = match self.models.load_preview(vm_cand) {
            Ok(l) => l,
            Err(e) => {
                self.weapons.rig = None;
                self.weapons.rig_error = Some(format!("Failed to load '{vm_name}': {e}"));
                return;
            }
        };
        let mut part_loads = Vec::new();
        for att in &bundle.attachments {
            let key = format!("{}:{}", att.group, att.item);
            if !self.weapons.active_attachments.contains(&key) {
                continue;
            }
            if let Some(pcand) = find_cand(&att.viewmodel)
                && let Ok(pload) = self.models.load_preview(pcand)
            {
                part_loads.push((att.item.clone(), att.viewmodel.clone(), att.tag.clone(), pload));
            }
        }
        let hands_load = hands_name.as_deref().and_then(|hn| {
            let c = find_cand(hn)?;
            self.models.load_preview(c).ok().map(|l| (hn.to_string(), l))
        });
        let composed = compose_rig(vm_load, vm_name, part_loads, hands_load, self.weapons.backdrop);
        // Prevent legacy dual-magazine models (e.g. `viewmodel_ak47` with both `tag_clip` and `tag_clip_02`)
        // from leaving a frozen duplicate clip inside the receiver during reload animations.
        if pose::bone_index(&composed.weapon_skel, "tag_clip").is_some() {
            for dup in ["tag_clip_02", "j_clip_2", "j_mag2"] {
                if pose::bone_index(&composed.weapon_skel, dup).is_some() {
                    self.weapons.overrides.hidden_tags.insert(dup.to_string());
                }
            }
        }
        self.weapons.rig = Some(composed);
        self.weapons.reset_camera_for_mode();
    }

    fn poll_weapon_textures(&mut self, ctx: &egui::Context) {
        while let Ok((name, r)) = self.weapons.tex_rx.try_recv() {
            if let (Ok(img), Some(v)) = (&r, &mut self.weapons.viewer) {
                v.upload_texture(&name, img);
            }
        }
        let (Some(viewer), Some(rig)) = (self.weapons.viewer.as_ref(), self.weapons.rig.as_ref()) else { return };
        let images = self.weapons.images.clone();
        let ifs_store = self.root.as_deref().and_then(crate::ifs::IfsStore::shared);
        if !self.weapons.textured || (images.is_none() && ifs_store.is_none()) {
            return;
        }
        let w_start = rig.backdrop_verts;
        let w_end = rig.hands_base_verts.unwrap_or(rig.base_model.surfaces.len());
        let detail_camo = if self.weapons.custom_camo.enabled && self.weapons.custom_camo_img.is_some() {
            None
        } else {
            self.weapons.active_detail_camo.as_ref()
        };
        let mut wanted: Vec<String> = Vec::new();
        for (s_idx, t) in rig.surface_tex.iter().enumerate() {
            if let Some(c) = &t.color {
                let lc = c.to_ascii_lowercase();
                if let Some(dc) = detail_camo
                    && s_idx >= w_start
                    && s_idx < w_end
                {
                    wanted.push(detail_camo_tex_key(&lc, &dc.detail_image, dc.detail_scale));
                } else {
                    wanted.push(lc);
                }
            }
            if let Some(n) = &t.normal {
                wanted.push(n.to_ascii_lowercase());
            }
            if let Some(s) = &t.spec {
                wanted.push(s.to_ascii_lowercase());
            }
        }
        wanted.sort();
        wanted.dedup();
        wanted.retain(|key| !viewer.has_texture(key) && self.weapons.tex_requested.insert(key.clone()));
        if wanted.is_empty() {
            return;
        }
        if let Some(ifs) = &ifs_store {
            wanted.sort_by_key(|k| {
                let base = parse_detail_camo_tex_key(k).map_or(k.as_str(), |(b, _, _)| b);
                let clean = base.strip_prefix(',').unwrap_or(base);
                ifs.resolve_image(clean).map_or(usize::MAX, |(a, _)| a)
            });
        }
        let (tx, ctx) = (self.weapons.tex_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            for key in wanted {
                let r = if let Some((base_k, detail_k, scale)) = parse_detail_camo_tex_key(&key) {
                    match (
                        modeltex::load_image_or_ifs(images.as_deref(), ifs_store.as_deref(), base_k),
                        modeltex::load_image_or_ifs(images.as_deref(), ifs_store.as_deref(), detail_k),
                    ) {
                        (Ok(base_img), Ok(detail_img)) => {
                            Ok(crate::weapon_camo::composite_detail_camo(&base_img, &detail_img, scale))
                        }
                        (Ok(base_img), Err(_)) => Ok(base_img),
                        (Err(e), _) => Err(format!("{e:#}")),
                    }
                } else {
                    modeltex::load_image_or_ifs(images.as_deref(), ifs_store.as_deref(), &key)
                        .map_err(|e| format!("{e:#}"))
                };
                let _ = tx.send((key, r));
                ctx.request_repaint();
            }
        });
    }

    pub(super) fn weapons_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.poll_weapons(&ctx);
        self.poll_anims(&ctx);
        self.models.poll_background(&ctx);
        if self.root.is_none() {
            crate::app::assetlist::empty_folder_state(ui, "Weapons");
            return;
        }
        if self.weapons.catalog.is_none() && self.weapons.rx.is_none() && self.weapons.for_root != self.root {
            self.start_weapon_scan();
        }
        // Automatically kick off rig/model & animation indexing once per opened game folder so
        // weapon viewmodels render without forcing the user to hunt through menus.
        if self.weapons.auto_scan_for_root != self.root && !self.models.is_surveying() {
            self.weapons.auto_scan_for_root.clone_from(&self.root);
            if self.models.can_scan_zone_models() {
                self.models.start_zone_scan();
            } else if self.models.can_build_index() {
                self.models.build_index();
            }
            if self.anims.anims.is_empty()
                && !self.anims.is_scanning()
                && !self.anims.has_scanned_root(self.root.as_deref())
            {
                self.start_anim_scan();
            }
        }
        self.refilter_weapons();

        // Zone 3 (Left): Searchable/sortable weapon list.
        egui::Panel::left("weapon_list").resizable(true).default_size(280.0).show(ui, |ui| super::fixed_panel_ui(ui, |ui| {
            let row_size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(row_size, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(self.weapons.rx.is_none(), egui::Button::new("Rescan").small()).clicked() {
                    self.start_weapon_scan();
                }
            });
            let mut prefs = self.settings.list_prefs(crate::settings::TabId::Weapons).clone();
            prefs.query = std::mem::take(&mut self.weapons.filter);
            crate::app::assetlist::controls(ui, crate::settings::TabId::Weapons, &mut prefs, &[crate::settings::SortKey::Name], &mut self.focus_search, &self.theme.icons);
            self.weapons.filter = prefs.query.clone();
            if prefs != *self.settings.list_prefs(crate::settings::TabId::Weapons) {
                self.settings.lists.insert(crate::settings::TabId::Weapons, prefs);
                self.save_settings();
            }
            if self.weapons.rx.is_some() {
                let d = self.weapons.progress.0.load(Ordering::Relaxed);
                let t = self.weapons.progress.1.load(Ordering::Relaxed);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(if t > 0 { format!("Scanning zones {d}/{t}…") } else { "Scanning zones…".into() });
                });
            }
            if let Some(cat) = &self.weapons.catalog {
                crate::app::assetlist::count_label(ui, self.weapons.visible.len(), cat.weapons.len(), "weapons");
            } else if self.weapons.rx.is_none() {
                if let Some(err) = &self.weapons.scan_error {
                    ui.colored_label(crate::app::extras::col(self.theme.colors.error), err);
                } else {
                    ui.weak("No weapons found.");
                }
            }
            let Some(cat) = self.weapons.catalog.clone() else { return };
            let mut clicked = None;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, crate::app::assetlist::row_height(ui), self.weapons.visible.len(), |ui, range| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                for row in range {
                    let Some(&idx) = self.weapons.visible.get(row) else { continue };
                    let Some(w) = cat.weapons.get(idx) else { continue };
                    let disp = cat.display_text(&w.display_name);
                    let label = if disp.is_empty() || disp == w.name {
                        format!("{}  [{}]", w.name, w.zone)
                    } else {
                        format!("{} ({disp})  [{}]", w.name, w.zone)
                    };
                    if ui.selectable_label(self.weapons.selected == Some(idx), label).clicked() {
                        clicked = Some(idx);
                    }
                }
            });
            if let Some(idx) = clicked {
                self.weapons.select_weapon(idx);
            }
        }));

        // Zone 3 (Right): Tabbed Weapon Inspector.
        egui::Panel::right("weapon_inspector").resizable(true).default_size(380.0).show(ui, |ui| super::fixed_panel_ui(ui, |ui| {
            weapon_inspector::inspector_ui(self, ui);
        }));

        // Central Workbench: Vulkan 3D Viewmodel Simulator + Timing/Notetrack Timeline.
        egui::CentralPanel::default().show(ui, |ui| {
            self.ensure_weapon_rig();
            let active_anim: Option<Animation> = self
                .weapons
                .active_anim_name
                .as_deref()
                .and_then(|name| self.anims.anims.iter().find(|a| a.name.eq_ignore_ascii_case(name)))
                .and_then(|e| e.anim.as_ref().ok())
                .cloned();
            let ads_anim: Option<Animation> = self
                .weapons
                .current_bundle()
                .and_then(|b| self.weapons.find_action_anim(b, FpvAnimPhase::AdsUp, false))
                .and_then(|(_, name)| self.anims.anims.iter().find(|a| a.name.eq_ignore_ascii_case(&name)))
                .and_then(|e| e.anim.as_ref().ok())
                .cloned();

            // Compact top simulation bar.
            let mut renderer_changed = false;
            ui.horizontal_wrapped(|ui| {
                renderer_changed |= viewer::renderer_dropdown_ui(
                    ui,
                    "weap_renderer",
                    &mut self.settings.renderer,
                    self.weapons.viewer.as_mut(),
                );
                let mut bg = self.weapons.backdrop;
                egui::ComboBox::from_id_salt("weap_backdrop")
                    .selected_text(WeaponBackdrop::ALL.iter().find(|(b, _)| *b == bg).map_or("", |(_, l)| *l))
                    .show_ui(ui, |ui| {
                        for (b, label) in WeaponBackdrop::ALL {
                            if ui.selectable_value(&mut bg, b, label).changed() {
                                self.weapons.backdrop = bg;
                                self.weapons.invalidate_rig();
                            }
                        }
                    });
                egui::ComboBox::from_id_salt("weap_shading")
                    .selected_text(Shading::ALL.iter().find(|(s, _)| *s == self.weapons.shading).map_or("", |(_, l)| *l))
                    .show_ui(ui, |ui| {
                        for (s, label) in Shading::ALL {
                            ui.selectable_value(&mut self.weapons.shading, s, label);
                        }
                    });
                if ui.selectable_label(self.weapons.camera_mode == WeaponCameraMode::FirstPerson, "FP").on_hover_text("First-person viewmodel perspective").clicked() {
                    self.weapons.camera_mode = WeaponCameraMode::FirstPerson;
                    self.weapons.reset_camera_for_mode();
                }
                if ui.selectable_label(self.weapons.camera_mode == WeaponCameraMode::Orbit, "Orbit").on_hover_text("Orbit around the weapon rig").clicked() {
                    self.weapons.release_cursor_lock(&ctx);
                    self.weapons.camera_mode = WeaponCameraMode::Orbit;
                    self.weapons.reset_camera_for_mode();
                }
                let ads_on = self.weapons.sim.ads_target > 0.5;
                if ui.selectable_label(ads_on, "ADS").on_hover_text("Simulate hip <-> ADS zoom using fAdsZoomFov & iAdsTransInTime").clicked() {
                    self.weapons.sim.ads_target = if ads_on { 0.0 } else { 1.0 };
                }
                if ui.button("Fire").clicked() {
                    self.weapons.sim.fire_once(&self.weapons.stats);
                    self.weapons.trigger_fpv_anim(FpvAnimPhase::Fire);
                }
                if ui.button("Burst 3").clicked() {
                    self.weapons.sim.trigger_burst(3);
                    self.weapons.trigger_fpv_anim(FpvAnimPhase::Fire);
                }
                if ui.button("Reload").clicked() {
                    self.weapons.sim.start_reload(&self.weapons.stats);
                    self.weapons.trigger_fpv_anim(FpvAnimPhase::Reload);
                }
                // One-click compatible operator viewhands swapper right on the viewport toolbar.
                let vh_label = self
                    .weapons
                    .overrides
                    .viewhands_override
                    .as_deref()
                    .map(|n| if is_base_viewhands_name(n) { format!("Hands: {n} [Base]") } else { format!("Hands: {n}") })
                    .unwrap_or_else(|| "Hands: None".to_string());
                self.weapons.refresh_candidates(&self.models);
                let stock_h = self.weapons.current_bundle().and_then(|b| b.hand_model.clone());
                let ranked_vh = self.weapons.ranked_viewhands(stock_h.as_deref(), active_anim.as_ref());
                let mut picked_hands: Option<Option<String>> = None;
                egui::ComboBox::from_id_salt("weap_toolbar_hands").selected_text(vh_label).show_ui(ui, |ui| {
                    if ui.selectable_label(self.weapons.overrides.viewhands_override.is_none(), "None (weapon only)").clicked() {
                        picked_hands = Some(None);
                    }
                    let has_supported = ranked_vh.iter().any(|(_, sup, _)| *sup);
                    for (name, sup, ov) in ranked_vh.iter().filter(|(_, sup, _)| !has_supported || *sup).take(120) {
                        let tag = if is_base_viewhands_name(name) {
                            format!("{name} [Base · {ov}b]")
                        } else if *sup {
                            format!("{name} [{ov}b]")
                        } else {
                            format!("{name} [fallback]")
                        };
                        let sel = self.weapons.overrides.viewhands_override.as_deref().is_some_and(|h| h.eq_ignore_ascii_case(name));
                        if ui.selectable_label(sel, tag).clicked() {
                            picked_hands = Some(Some(name.clone()));
                        }
                    }
                });
                if let Some(choice) = picked_hands {
                    self.weapons.user_cleared_hands = choice.is_none();
                    self.weapons.overrides.viewhands_override = choice;
                    self.weapons.invalidate_rig();
                }
                let fov_lock_lbl = if self.weapons.overrides.fov_locked { "FOV: Locked" } else { "FOV: Free" };
                if ui
                    .selectable_label(self.weapons.overrides.fov_locked, fov_lock_lbl)
                    .on_hover_text("Lock/unlock viewmodel & world FOV sliders and mouse-wheel zoom")
                    .clicked()
                {
                    self.weapons.overrides.fov_locked = !self.weapons.overrides.fov_locked;
                }
                ui.checkbox(&mut self.weapons.show_grid, "Grid");
                if ui.small_button("Reset view").clicked() {
                    self.weapons.reset_camera_for_mode();
                }
            });
            if renderer_changed {
                self.save_settings();
            }

            // Step real-time recoil / ADS / reload simulation.
            let dt = ui.input(|i| i.stable_dt).clamp(0.0, 0.05);
            self.weapons.sim.sync_clip(&self.weapons.stats);
            let sim_active = self.weapons.sim.muzzle_flash_timer > 0.0
                || self.weapons.sim.burst_left > 0
                || self.weapons.sim.reload_timer > 0.0
                || (self.weapons.sim.ads_blend - self.weapons.sim.ads_target).abs() > 0.005
                || self.weapons.sim.gun_kick.iter().any(|v| v.abs() > 0.01)
                || self.weapons.sim.view_kick.iter().any(|v| v.abs() > 0.01)
                || self.weapons.custom_camo.is_animated();
            if sim_active || self.weapons.camera_mode == WeaponCameraMode::FirstPerson {
                self.weapons.sim.step(dt, &self.weapons.stats);
            }
            if sim_active {
                ctx.request_repaint();
            } else if self.weapons.camera_mode == WeaponCameraMode::FirstPerson {
                // Smooth ~60 Hz breathing sway without uncapped idle GPU spin.
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
            }

            // Advance active XAnim and automatically chain one-shot FPS actions back to SprintLoop / Idle.
            if let Some(a) = &active_anim {
                let last = (a.num_frames as f32).max(1.0);
                if self.weapons.anim_playing {
                    self.weapons.anim_frame += dt * a.frame_rate * self.weapons.anim_speed;
                    if self.weapons.anim_frame > last {
                        if self.weapons.anim_looping {
                            self.weapons.anim_frame %= last;
                        } else if self.weapons.camera_mode == WeaponCameraMode::FirstPerson {
                            let next = match self.weapons.fpv_phase {
                                FpvAnimPhase::SprintIn if self.weapons.was_sprinting => FpvAnimPhase::SprintLoop,
                                _ if self.weapons.was_sprinting => FpvAnimPhase::SprintLoop,
                                _ => FpvAnimPhase::Idle,
                            };
                            self.weapons.trigger_fpv_anim(next);
                        } else {
                            self.weapons.anim_frame = last;
                            self.weapons.anim_playing = false;
                        }
                    }
                    ctx.request_repaint();
                }
            }

            // Reserve bottom strip for timeline & status HUD.
            let timeline_h = 68.0;
            let avail_h = (ui.available_height() - timeline_h).max(120.0);
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), avail_h), egui::Sense::click_and_drag());
            let ppp = ctx.pixels_per_point();
            let size = ((rect.width() * ppp).round() as u32, (rect.height() * ppp).round() as u32);
            let mut move_speed = 0.0f32;
            let mut sprinting = false;
            if self.weapons.camera_mode == WeaponCameraMode::FirstPerson {
                // Click inside viewport to lock mouse for authentic CoD WASD + mouse-look simulation; Esc unlocks.
                if self.weapons.cursor_locked {
                    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                        self.weapons.set_cursor_locked(&ctx, false);
                    } else {
                        let (delta, scroll, w_k, s_k, a_k, d_k, c_k, v_k, f_k, shift_k, space_k, r_k, lmb_down, lmb_pressed, rmb_down) = ctx.input(|i| {
                            let mut sum = egui::Vec2::ZERO;
                            for ev in &i.events {
                                if let egui::Event::MouseMoved(d) = ev {
                                    sum += *d;
                                }
                            }
                            (
                                sum,
                                i.smooth_scroll_delta.y,
                                i.key_down(egui::Key::W),
                                i.key_down(egui::Key::S),
                                i.key_down(egui::Key::A),
                                i.key_down(egui::Key::D),
                                i.key_pressed(egui::Key::C),
                                i.key_pressed(egui::Key::V),
                                i.key_pressed(egui::Key::F),
                                i.modifiers.shift,
                                i.key_pressed(egui::Key::Space),
                                i.key_pressed(egui::Key::R),
                                i.pointer.primary_down(),
                                i.pointer.primary_pressed(),
                                i.pointer.secondary_down(),
                            )
                        });
                        if self.weapons.skip_next_mouse_delta {
                            self.weapons.skip_next_mouse_delta = false;
                        } else if delta != egui::Vec2::ZERO {
                            self.weapons.camera.look(delta.x, delta.y, 0.0024);
                        }
                        if scroll.abs() > 0.1 && !self.weapons.overrides.fov_locked {
                            self.weapons.overrides.viewmodel_fov = (self.weapons.overrides.viewmodel_fov - scroll * 0.04).clamp(45.0, 95.0);
                        }
                        if c_k {
                            self.weapons.fpv_kin.stance = match self.weapons.fpv_kin.stance {
                                crate::fpv_sim::FpvStance::Stand => crate::fpv_sim::FpvStance::Crouch,
                                crate::fpv_sim::FpvStance::Crouch => crate::fpv_sim::FpvStance::Prone,
                                crate::fpv_sim::FpvStance::Prone => crate::fpv_sim::FpvStance::Stand,
                            };
                        }
                        // CoD WASD movement in horizontal plane + Space jump with landing dip.
                        let fwd_in = f32::from(w_k) - f32::from(s_k);
                        let right_in = f32::from(d_k) - f32::from(a_k);
                        let look_yaw = self.weapons.camera.yaw - std::f32::consts::PI;
                        let fwd_xy = Vec3::new(look_yaw.cos(), look_yaw.sin(), 0.0);
                        let right_xy = Vec3::new(look_yaw.sin(), -look_yaw.cos(), 0.0);
                        let wish = (fwd_xy * fwd_in + right_xy * right_in).normalize_or_zero();
                        sprinting = shift_k && !rmb_down && self.weapons.fpv_kin.stance == crate::fpv_sim::FpvStance::Stand;
                        let speed = if sprinting {
                            285.0
                        } else if rmb_down {
                            120.0
                        } else {
                            match self.weapons.fpv_kin.stance {
                                crate::fpv_sim::FpvStance::Stand => 190.0,
                                crate::fpv_sim::FpvStance::Crouch => 123.5,
                                crate::fpv_sim::FpvStance::Prone => 57.0,
                            }
                        };
                        move_speed = wish.length() * speed;
                        let mut eye = self.weapons.camera.eye();
                        eye += wish * speed * dt;
                        eye.x = eye.x.clamp(-240.0, 520.0);
                        eye.y = eye.y.clamp(-240.0, 240.0);
                        if space_k && self.weapons.fp_z_offset <= 0.01 {
                            self.weapons.fpv_kin.stance = crate::fpv_sim::FpvStance::Stand;
                            self.weapons.fp_vel_z = 250.0;
                        }
                        let was_airborne = self.weapons.fp_z_offset > 0.5;
                        self.weapons.fp_vel_z -= 800.0 * dt;
                        self.weapons.fp_z_offset += self.weapons.fp_vel_z * dt;
                        if self.weapons.fp_z_offset <= 0.0 {
                            if was_airborne {
                                self.weapons.fpv_kin.on_land(self.weapons.fp_vel_z);
                            }
                            self.weapons.fp_z_offset = 0.0;
                            self.weapons.fp_vel_z = 0.0;
                        }
                        let stance_dz = self.weapons.fpv_kin.eye_z_smooth - crate::fpv_sim::FpvStance::Stand.eye_height();
                        eye.z = self.weapons.fp_z_offset + stance_dz;
                        let look_dir = (self.weapons.camera.target - self.weapons.camera.eye()).normalize_or_zero();
                        self.weapons.camera.target = eye + look_dir * self.weapons.camera.dist;
                        // CoD combat & XAnim state machine: Sprint, ADS, Fire, Reload, Melee (V), Inspect (F).
                        let moving_fwd = w_k && !s_k;
                        let now_sprinting = sprinting && moving_fwd && self.weapons.fp_z_offset <= 0.01;
                        if now_sprinting && !self.weapons.was_sprinting {
                            if self.weapons.fpv_phase != FpvAnimPhase::Reload {
                                self.weapons.trigger_fpv_anim(FpvAnimPhase::SprintIn);
                            }
                        } else if !now_sprinting && self.weapons.was_sprinting
                            && matches!(self.weapons.fpv_phase, FpvAnimPhase::SprintIn | FpvAnimPhase::SprintLoop)
                        {
                            self.weapons.trigger_fpv_anim(FpvAnimPhase::SprintOut);
                        }
                        self.weapons.was_sprinting = now_sprinting;

                        self.weapons.sim.ads_target = if rmb_down { 1.0 } else { 0.0 };
                        self.weapons.was_ads = rmb_down;

                        if r_k {
                            self.weapons.sim.start_reload(&self.weapons.stats);
                            self.weapons.trigger_fpv_anim(FpvAnimPhase::Reload);
                        } else if v_k {
                            self.weapons.trigger_fpv_anim(FpvAnimPhase::Melee);
                        } else if f_k {
                            self.weapons.trigger_fpv_anim(FpvAnimPhase::Inspect);
                        }
                        self.weapons.auto_fire_timer = (self.weapons.auto_fire_timer - dt).max(0.0);
                        if lmb_pressed || (lmb_down && self.weapons.auto_fire_timer <= 0.0) {
                            self.weapons.sim.fire_once(&self.weapons.stats);
                            self.weapons.trigger_fpv_anim(FpvAnimPhase::Fire);
                            let rpm = self.weapons.stats.rpm().unwrap_or(600.0).clamp(60.0, 1800.0);
                            self.weapons.auto_fire_timer = 60.0 / rpm;
                        }
                        ctx.request_repaint();
                    }
                } else {
                    if resp.clicked() && self.weapons.rig.is_some() {
                        self.weapons.set_cursor_locked(&ctx, true);
                    } else if resp.dragged_by(egui::PointerButton::Primary) || resp.dragged_by(egui::PointerButton::Secondary) {
                        let delta = resp.drag_delta();
                        self.weapons.camera.look(delta.x, delta.y, 0.003);
                    }
                    if resp.hovered() && !self.weapons.overrides.fov_locked {
                        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                        if scroll.abs() > 0.1 {
                            self.weapons.overrides.viewmodel_fov = (self.weapons.overrides.viewmodel_fov - scroll * 0.04).clamp(45.0, 95.0);
                        }
                    }
                }
                self.weapons.fpv_kin.step(
                    dt,
                    self.weapons.camera.yaw - std::f32::consts::PI,
                    self.weapons.camera.pitch,
                    self.weapons.sim.ads_blend,
                    move_speed,
                    sprinting,
                    self.weapons.fp_z_offset <= 0.01,
                    &self.weapons.stats,
                );
            } else {
                self.weapons.release_cursor_lock(&ctx);
                viewer::camera_input(ui, &resp, rect.height(), &mut self.weapons.camera, self.settings.camera_style, 1.0);
            }

            if self.weapons.viewer.is_none() {
                self.weapons.viewer = self.wgpu_state.as_ref().map(Viewer::new);
                if let Some(v) = &mut self.weapons.viewer {
                    v.set_chrome(&self.render_chrome);
                }
                self.weapons.uploaded = false;
            }
            if self.weapons.camo_tex_dirty {
                if let (Some(v), Some(img)) = (&mut self.weapons.viewer, &self.weapons.custom_camo_img) {
                    v.upload_texture(&self.weapons.custom_camo.tex_key, img);
                }
                self.weapons.camo_tex_dirty = false;
                self.weapons.uploaded = false;
                self.weapons.last_pose_key = None;
            }
            let cur_images = self.models.images();
            let cur_ptr = cur_images.as_ref().map_or(0, |c| Arc::as_ptr(c) as usize);
            if cur_ptr != self.weapons.images_ptr {
                self.weapons.images_ptr = cur_ptr;
                self.weapons.tex_requested.clear();
            }
            self.weapons.images = cur_images;
            self.poll_weapon_textures(&ctx);

            let eff_fov = self.weapons.sim.current_fov(self.weapons.overrides.viewmodel_fov, &self.weapons.stats);
            let mut tex = None;
            if let (Some(v), Some(rig)) = (&mut self.weapons.viewer, &mut self.weapons.rig) {
                v.set_backend(self.settings.renderer);
                v.set_fov_deg(cod_fov_to_vertical_deg(eff_fov));
                v.set_grid(self.weapons.show_grid, 16.0, 256.0);
                let sky = match self.weapons.backdrop {
                    WeaponBackdrop::SkyboxRange => Some(([0.44, 0.65, 0.90], [0.22, 0.30, 0.38])),
                    WeaponBackdrop::StudioCyclorama => Some(([0.16, 0.18, 0.22], [0.08, 0.09, 0.11])),
                    WeaponBackdrop::RangeGridRoom => Some(([0.10, 0.12, 0.15], [0.06, 0.07, 0.09])),
                    WeaponBackdrop::ClearDark => None,
                };
                v.set_studio_sky(sky);
                let w_start = rig.backdrop_verts;
                let w_end = rig.hands_base_verts.unwrap_or(rig.base_model.surfaces.len());
                let w_count = w_end.saturating_sub(w_start);
                if self.weapons.custom_camo.surface_mask.len() != w_count {
                    self.weapons.custom_camo.surface_mask = vec![true; w_count];
                }
                if !self.weapons.uploaded {
                    let mut eff_tex = rig.surface_tex.clone();
                    if self.weapons.custom_camo.enabled && self.weapons.custom_camo_img.is_some() {
                        for s_idx in w_start..w_end {
                            if self.weapons.custom_camo.surface_mask.get(s_idx - w_start).copied().unwrap_or(true)
                                && let Some(st) = eff_tex.get_mut(s_idx)
                            {
                                st.color = Some(self.weapons.custom_camo.tex_key.clone());
                            }
                        }
                    } else if let Some(dc) = &self.weapons.active_detail_camo {
                        for s_idx in w_start..w_end {
                            if let Some(st) = eff_tex.get_mut(s_idx)
                                && let Some(base_c) = st.color.as_deref()
                            {
                                st.color = Some(detail_camo_tex_key(
                                    &base_c.to_ascii_lowercase(),
                                    &dc.detail_image,
                                    dc.detail_scale,
                                ));
                            }
                        }
                    }
                    v.set_model(Some(&rig.base_model), &eff_tex, &rig.surface_states, &rig.surface_env);
                    self.weapons.uploaded = true;
                    self.weapons.last_pose_key = None;
                }
                let fp = self.weapons.camera_mode == WeaponCameraMode::FirstPerson;
                let eye = self.weapons.camera.eye();
                let fp_pov = fp.then(|| {
                    let look_yaw = self.weapons.camera.yaw - std::f32::consts::PI;
                    let look_pitch = self.weapons.camera.pitch;
                    (eye, look_yaw, look_pitch)
                });
                let hide_hash = crate::dobj::HidePartBits::from_tag_names(&rig.weapon_skel, &self.weapons.overrides.hidden_tags).digest();
                let camo_hash = if self.weapons.custom_camo.enabled {
                    self.weapons.custom_camo.uv_scale.to_bits()
                        ^ (self.weapons.custom_camo.anim_mode as u32).rotate_left(7)
                        ^ if self.weapons.custom_camo.is_animated() { self.weapons.sim.time.to_bits() } else { 0 }
                } else {
                    0
                };
                let pose_key = (
                    self.weapons.active_anim_name.clone(),
                    active_anim.is_some(),
                    self.weapons.anim_frame.to_bits(),
                    self.weapons.sim.ads_blend.to_bits() ^ hide_hash.rotate_left(17) ^ camo_hash,
                    [
                        self.weapons.sim.gun_kick[0].to_bits(),
                        self.weapons.sim.gun_kick[1].to_bits(),
                        self.weapons.sim.gun_kick[2].to_bits(),
                        self.weapons.sim.view_kick[0].to_bits(),
                        self.weapons.sim.view_kick[1].to_bits(),
                        if fp || self.weapons.custom_camo.is_animated() { self.weapons.sim.time.to_bits() } else { 0 },
                        if let Some((_, ly, lp)) = fp_pov {
                            ly.to_bits() ^ lp.to_bits().rotate_left(13) ^ self.weapons.fpv_kin.sway[0].to_bits().rotate_left(5) ^ self.weapons.fpv_kin.land_dip.to_bits().rotate_left(9)
                        } else {
                            self.weapons.sim.reload_timer.to_bits()
                        },
                    ],
                    self.weapons.overrides.viewmodel_offset.map(f32::to_bits),
                    if fp { eye.to_array().map(f32::to_bits) } else { [0; 3] },
                    fp,
                );
                if self.weapons.last_pose_key.as_ref() != Some(&pose_key) {
                    apply_rig_pose(
                        rig,
                        active_anim.as_ref(),
                        ads_anim.as_ref(),
                        self.weapons.anim_frame,
                        &self.weapons.sim,
                        &self.weapons.stats,
                        &self.weapons.fpv_kin,
                        self.weapons.overrides.viewmodel_offset,
                        &self.weapons.overrides.hidden_tags,
                        &self.weapons.custom_camo,
                        fp,
                        fp_pov,
                    );
                    v.update_pose(&rig.posed_model);
                    self.weapons.last_pose_key = Some(pose_key);
                }
                v.set_features(true, true);
                tex = v.render(size, &self.weapons.camera, self.weapons.shading, Cull::Material, false, &rig.surface_visible);
            }

            let painter = ui.painter();
            let tcols = &self.theme.colors;
            match tex {
                Some(id) => {
                    painter.image(id, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                    // Dynamic CoD-style hip-fire reticle (spreads on kick/fire, fades smoothly out during ADS).
                    if self.weapons.camera_mode == WeaponCameraMode::FirstPerson {
                        let c = rect.center() + egui::vec2(
                            (self.weapons.sim.view_kick[1] + self.weapons.sim.head_shake[1]) * 4.0,
                            -(self.weapons.sim.view_kick[0] + self.weapons.sim.head_shake[0]) * 4.0,
                        );
                        let alpha = (1.0 - self.weapons.sim.ads_blend * 0.9).clamp(0.0, 1.0);
                        if alpha > 0.05 {
                            let gap = 5.0 + self.weapons.sim.gun_kick[2].abs() * 2.5 + self.weapons.sim.view_kick[0].abs() * 1.8;
                            let tick = 7.0;
                            let ch_col = crate::app::extras::col3(tcols.accent).gamma_multiply(alpha);
                            let stroke = egui::Stroke::new(1.5, ch_col);
                            painter.line_segment([c - egui::vec2(gap + tick, 0.0), c - egui::vec2(gap, 0.0)], stroke);
                            painter.line_segment([c + egui::vec2(gap, 0.0), c + egui::vec2(gap + tick, 0.0)], stroke);
                            painter.line_segment([c - egui::vec2(0.0, gap + tick), c - egui::vec2(0.0, gap)], stroke);
                            painter.line_segment([c + egui::vec2(0.0, gap), c + egui::vec2(0.0, gap + tick)], stroke);
                            painter.circle_filled(c, 1.5, ch_col);
                        }
                        // Lower-left compact in-game ammo badge.
                        let ammo_txt = if self.weapons.sim.reload_progress().is_some() {
                            "RELOADING".to_string()
                        } else {
                            format!("{:>2} | {}", self.weapons.sim.ammo, self.weapons.sim.clip_size)
                        };
                        let ag = painter.layout_no_wrap(ammo_txt, egui::FontId::monospace(14.0), crate::app::extras::col(tcols.text));
                        let ap = Pos2::new(rect.left() + 12.0, rect.bottom() - 12.0 - ag.size().y);
                        painter.rect_filled(Rect::from_min_size(ap - egui::vec2(8.0, 4.0), ag.size() + egui::vec2(16.0, 8.0)), 4.0, crate::app::extras::col(tcols.panel_fill).gamma_multiply(0.8));
                        painter.galley(ap, ag, crate::app::extras::col(tcols.text));
                    }
                    // Highlight selected bone marker.
                    if let (Some(bname), Some(rig)) = (self.weapons.selected_bone.as_deref(), self.weapons.rig.as_ref()) {
                        if let Some(xf) = pose::bone_world_xform(&rig.weapon_skel, &rig.last_bones, bname) {
                            if let Some(q) = self.weapons.camera.project(xf.pos.to_array(), size) {
                                let p = Pos2::new(rect.min.x + q[0], rect.min.y + q[1]);
                                let col_hi = crate::app::extras::col3(tcols.warning);
                                painter.circle_stroke(p, 7.0, egui::Stroke::new(2.0, col_hi));
                                painter.text(p + egui::vec2(10.0, -6.0), egui::Align2::LEFT_CENTER, bname, egui::FontId::monospace(10.0), col_hi);
                            }
                        }
                    }
                    // Muzzle flash indicator on fire.
                    if self.weapons.sim.muzzle_flash_timer > 0.0 {
                        if let Some(rig) = self.weapons.rig.as_ref() {
                            if let Some(xf) = pose::bone_world_xform(&rig.weapon_skel, &rig.last_bones, "tag_flash") {
                                if let Some(q) = self.weapons.camera.project(xf.pos.to_array(), size) {
                                    let p = Pos2::new(rect.min.x + q[0], rect.min.y + q[1]);
                                    painter.circle_filled(p, 16.0 * (self.weapons.sim.muzzle_flash_timer / 0.045), crate::app::extras::col3(tcols.warning).gamma_multiply(0.8));
                                }
                            }
                        }
                    }
                    // Top-left live HUD readout.
                    let rpm = self.weapons.stats.rpm().map_or("—".to_string(), |r| format!("{r:.0} RPM"));
                    let attach_lbl = self.weapons.rig.as_ref().map(|r| r.attach_mode.label()).unwrap_or_default();
                    let hud = format!(
                        "{}  ·  {attach_lbl}  ·  FOV {eff_fov:.1}°  ·  kick {:.2}°/{:.2}°",
                        rpm,
                        self.weapons.sim.view_kick[0],
                        self.weapons.sim.head_shake[0],
                    );
                    let galley = painter.layout_no_wrap(hud, egui::FontId::monospace(10.5), crate::app::extras::col(tcols.text));
                    let at = rect.left_top() + egui::vec2(8.0, 8.0);
                    painter.rect_filled(Rect::from_min_size(at - egui::vec2(4.0, 2.0), galley.size() + egui::vec2(8.0, 4.0)), 4.0, crate::app::extras::col(tcols.panel_fill).gamma_multiply(0.82));
                    painter.galley(at, galley, crate::app::extras::col(tcols.text));
                    // Compact FP mouse-lock control hint in bottom-center.
                    if self.weapons.camera_mode == WeaponCameraMode::FirstPerson {
                        let hint = if self.weapons.cursor_locked {
                            "LOCKED · WASD · Shift Sprint · C Stance · Space Jump · LMB Fire · RMB ADS · R Reload · V Melee · F Inspect · Esc Unlock"
                        } else {
                            "Click viewport to play (WASD · LMB Fire · RMB ADS · R Reload · V Melee · F Inspect)"
                        };
                        let hg = painter.layout_no_wrap(hint.to_string(), egui::FontId::proportional(11.0), crate::app::extras::col(tcols.weak_text));
                        let hp = Pos2::new(rect.center().x - hg.size().x * 0.5, rect.bottom() - 10.0 - hg.size().y);
                        painter.rect_filled(Rect::from_min_size(hp - egui::vec2(8.0, 3.0), hg.size() + egui::vec2(16.0, 6.0)), 4.0, crate::app::extras::col(tcols.panel_fill).gamma_multiply(0.75));
                        painter.galley(hp, hg, crate::app::extras::col(tcols.weak_text));
                    }
                    viewer::draw_orientation_triad(painter, rect, &self.weapons.camera, &self.theme.markers);
                }
                None => {
                    painter.rect_filled(rect, 0.0, crate::app::extras::rgb(self.theme.markers.viewport_bg));
                    let is_surveying = self.models.is_surveying();
                    let zone_scanning = self.models.zone_scan_running();
                    let index_building = self.models.index_building();
                    let anim_scanning = self.anims.is_scanning();
                    let mut trigger_zone_scan = false;
                    let mut trigger_build_index = false;
                    let mut trigger_anim_scan = false;

                    let mut overlay_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(rect.shrink2(egui::vec2(24.0, 24.0)))
                            .layout(egui::Layout::top_down(egui::Align::Center)),
                    );
                    overlay_ui.set_clip_rect(rect);
                    {
                        let ui = &mut overlay_ui;
                        ui.add_space((rect.height() * 0.34).max(16.0));
                        if self.weapons.selected.is_none() {
                            ui.weak("Select a weapon on the left to launch the viewmodel simulator.");
                        } else if is_surveying || zone_scanning || index_building {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                let status = if zone_scanning {
                                    let (d, t) = self.models.zone_scan_progress();
                                    if t > 0 {
                                        format!("Scanning zone models {d}/{t}…")
                                    } else {
                                        "Scanning zone models…".to_string()
                                    }
                                } else if index_building {
                                    let (d, t) = self.models.index_build_progress();
                                    if t > 0 {
                                        format!("Building model index {d}/{t}…")
                                    } else {
                                        "Building model index…".to_string()
                                    }
                                } else {
                                    "Surveying game folder…".to_string()
                                };
                                ui.label(status);
                            });
                            ui.weak("The weapon viewmodel will render automatically once indexing completes.");
                        } else {
                            let msg = self
                                .weapons
                                .rig_error
                                .as_deref()
                                .unwrap_or("The GPU renderer is not available.");
                            ui.label(msg);
                            ui.add_space(8.0);
                            if self.models.supports_zone_model_scan()
                                && ui.button("Scan Rigs & Models").clicked()
                            {
                                trigger_zone_scan = true;
                            }
                            if self.models.supports_model_index()
                                && ui.button("Build Model Index").clicked()
                            {
                                trigger_build_index = true;
                            }
                            if self.anims.anims.is_empty()
                                && !anim_scanning
                                && ui.button("Scan Anims").clicked()
                            {
                                trigger_anim_scan = true;
                            }
                        }
                        if anim_scanning {
                            ui.add_space(4.0);
                            let (d, t) = self.anims.scan_progress();
                            ui.weak(if t > 0 {
                                format!("Loading animations {d}/{t}…")
                            } else {
                                "Loading animations…".to_string()
                            });
                        }
                    }
                    if trigger_zone_scan {
                        self.models.start_zone_scan();
                    }
                    if trigger_build_index {
                        self.models.build_index();
                    }
                    if trigger_anim_scan {
                        self.start_anim_scan();
                    }
                }
            }

            // Interactive Timing & Notetrack Timeline bar below viewport.
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.small_button(if self.weapons.anim_playing { "Pause" } else { "Play" }).clicked() {
                    self.weapons.anim_playing = !self.weapons.anim_playing;
                }
                ui.checkbox(&mut self.weapons.anim_looping, "Loop");
                ui.add(egui::DragValue::new(&mut self.weapons.anim_speed).speed(0.05).range(0.1..=4.0).prefix("×"));
                let anim_lbl = self.weapons.active_anim_name.as_deref().unwrap_or("none");
                ui.monospace(format!("anim: {anim_lbl}"));
                if let Some(p) = self.weapons.sim.reload_progress() {
                    ui.add(egui::ProgressBar::new(p).desired_width(120.0).text("Reloading"));
                }
            });
            let max_f = active_anim.as_ref().map_or(30.0, |a| (a.num_frames as f32).max(1.0));
            ui.add(egui::Slider::new(&mut self.weapons.anim_frame, 0.0..=max_f).text("frame"));
            if let Some(a) = &active_anim {
                if !a.notifies.is_empty() {
                    let preview: String = a.notifies.iter().take(6).map(|(n, t)| format!("{n}@{:.0}", t * max_f)).collect::<Vec<_>>().join("  ·  ");
                    ui.weak(format!("Notetracks: {preview}"));
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_weapon_model_skips_tag_origin_and_finds_real_viewmodel() {
        let mut bundle = WeaponBundle {
            name: "aa12_mp".into(),
            viewmodels: vec!["tag_origin".into()],
            anims: vec![crate::zone::iw_assets::WeaponSlotAnim {
                slot: "WEAP_ANIM_IDLE".into(),
                anim_name: "viewmodel_aa12_idle".into(),
            }],
            ..Default::default()
        };
        let cands = vec![crate::modeltab::PreviewModel {
            name: "viewmodel_aa12".into(),
            file: "viewmodel_aa12_10".into(),
            zone: None,
            bones: Default::default(),
        }];
        assert_eq!(
            resolve_weapon_model_name(&bundle, None, &cands).as_deref(),
            Some("viewmodel_aa12"),
            "should skip tag_origin and match viewmodel_aa12 from anim/weapon name"
        );

        // When a non-placeholder viewmodel exists in bundle.viewmodels[1], prefer it directly.
        bundle.viewmodels.push("viewmodel_aa12".into());
        assert_eq!(resolve_weapon_model_name(&bundle, None, &cands).as_deref(), Some("viewmodel_aa12"));
    }

    #[test]
    fn resolve_weapon_model_prefers_viewmodel_over_worldmodel_when_slot0_is_tag_origin() {
        let bundle = WeaponBundle {
            name: "cheytac_mp".into(),
            viewmodels: vec!["tag_origin".into()],
            worldmodels: vec!["weapon_cheytac".into()],
            anims: vec![crate::zone::iw_assets::WeaponSlotAnim {
                slot: "WEAP_ANIM_IDLE".into(),
                anim_name: "viewmodel_cheytac_idle".into(),
            }],
            ..Default::default()
        };
        let cands = vec![
            crate::modeltab::PreviewModel {
                name: "weapon_cheytac".into(),
                file: "weapon_cheytac_10".into(),
                zone: None,
                bones: Default::default(),
            },
            crate::modeltab::PreviewModel {
                name: "viewmodel_cheytac".into(),
                file: "viewmodel_cheytac_10".into(),
                zone: None,
                bones: Default::default(),
            },
        ];
        assert_eq!(
            resolve_weapon_model_name(&bundle, None, &cands).as_deref(),
            Some("viewmodel_cheytac"),
            "must pick first-person viewmodel_cheytac instead of 3rd-person weapon_cheytac"
        );
        assert!((cod_fov_to_vertical_deg(65.0) - 51.08).abs() < 0.2);
    }

    #[test]
    fn resolve_weapon_model_never_picks_melee_knife_for_rifle() {
        let bundle = WeaponBundle {
            name: "msr_mp".into(),
            viewmodels: vec!["tag_origin".into()],
            extra_models: vec![("knife".into(), "viewmodel_knife".into())],
            anims: vec![crate::zone::iw_assets::WeaponSlotAnim {
                slot: "WEAP_ANIM_IDLE".into(),
                anim_name: "viewmodel_cheytac_idle".into(),
            }],
            ..Default::default()
        };
        let cands = vec![
            crate::modeltab::PreviewModel {
                name: "viewmodel_knife".into(),
                file: "viewmodel_knife_10".into(),
                zone: None,
                bones: Default::default(),
            },
            crate::modeltab::PreviewModel {
                name: "viewmodel_cheytac".into(),
                file: "viewmodel_cheytac_10".into(),
                zone: None,
                bones: Default::default(),
            },
        ];
        assert_eq!(
            resolve_weapon_model_name(&bundle, None, &cands).as_deref(),
            Some("viewmodel_cheytac"),
            "must skip extra_models knife and resolve viewmodel_cheytac from idle anim"
        );
    }

    #[test]
    fn refresh_candidates_clears_rig_key_when_preview_key_changes_while_unloaded() {
        let mut ws = WeaponState::default();
        ws.rig_key = Some(("viewmodel_ak47".into(), None, WeaponBackdrop::RangeGridRoom, 0, 0));
        ws.cached_cands_key = Some(12345);
        let mt = crate::modeltab::ModelTab::new();
        ws.refresh_candidates(&mt);
        assert!(ws.rig_key.is_none(), "rig_key should reset when candidate set changes and no rig is loaded");
    }

    #[test]
    fn reset_clears_auto_scan_and_user_cleared_hands_flags() {
        let mut ws = WeaponState::default();
        ws.auto_scan_for_root = Some(PathBuf::from("dummy"));
        ws.user_cleared_hands = true;
        ws.reset();
        assert!(ws.auto_scan_for_root.is_none());
        assert!(!ws.user_cleared_hands);
    }

    #[test]
    fn resolve_weapon_model_rejects_clip_and_prefers_viewmodel_over_worldmodel() {
        let bundle = WeaponBundle {
            name: "cheytachw_mp".into(),
            viewmodels: vec!["tag_origin".into(), "weapon_m16_clip".into()],
            worldmodels: vec!["weapon_m16_clip".into()],
            anims: vec![crate::zone::iw_assets::WeaponSlotAnim {
                slot: "WEAP_ANIM_IDLE".into(),
                anim_name: "viewmodel_cheytac_idle".into(),
            }],
            ..Default::default()
        };
        let cands = vec![
            crate::modeltab::PreviewModel {
                name: "weapon_m16_clip".into(),
                file: "weapon_m16_clip_10".into(),
                zone: None,
                bones: Default::default(),
            },
            crate::modeltab::PreviewModel {
                name: "viewmodel_cheytac".into(),
                file: "viewmodel_cheytac_10".into(),
                zone: None,
                bones: Default::default(),
            },
        ];
        assert!(is_placeholder_model("weapon_m16_clip"));
        assert_eq!(
            resolve_weapon_model_name(&bundle, None, &cands).as_deref(),
            Some("viewmodel_cheytac"),
            "must skip weapon_m16_clip and resolve viewmodel_cheytac"
        );
    }

    #[test]
    fn select_weapon_ignores_non_viewhands_hand_model_like_knife() {
        let mut ws = WeaponState::default();
        let cat = WeaponCatalog {
            weapons: vec![WeaponBundle {
                name: "cheytac_mp".into(),
                hand_model: Some("viewmodel_knife".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        ws.catalog = Some(Arc::new(cat));
        ws.select_weapon(0);
        assert!(
            ws.overrides.viewhands_override.is_none(),
            "viewmodel_knife must never be adopted as viewhands_override"
        );
    }

    #[test]
    fn fp_look_rotation_matches_camera_forward_and_up_for_pitch_and_yaw() {
        for &(yaw, pitch) in &[(std::f32::consts::PI, 0.5_f32), (1.2, -0.6), (-2.1, 0.8)] {
            let mut cam = Camera::default();
            cam.yaw = yaw;
            cam.pitch = pitch;
            let (dir, right, up) = cam.axes();
            let look_rot = Quat::from_rotation_z(yaw - std::f32::consts::PI) * Quat::from_rotation_y(pitch);
            assert!(((look_rot * Vec3::X) - (-dir)).length() < 1e-4, "forward mismatch at yaw={yaw} pitch={pitch}");
            assert!(((look_rot * Vec3::Z) - up).length() < 1e-4, "up mismatch at yaw={yaw} pitch={pitch}");
            assert!(((look_rot * Vec3::Y) - (-right)).length() < 1e-4, "left mismatch at yaw={yaw} pitch={pitch}");
        }
    }
}
