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

/// Discriminated inspector tab state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum WeaponInspectorTab {
    #[default]
    RigAnims,
    Attributes,
    PartsBones,
    RecoilSim,
    PortExport,
}

impl WeaponInspectorTab {
    pub(super) const ALL: [(Self, &'static str); 5] = [
        (Self::RigAnims, "Rig & Anims"),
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

pub(super) struct ComposedRig {
    pub(super) base_model: Model,
    pub(super) posed_model: Model,
    pub(super) weapon_weights: Vec<Vec<Vec<(u32, f32)>>>,
    pub(super) weapon_skel: Skeleton,
    pub(super) weapon_bind: Vec<pose::Xform>,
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
    pub(super) ads_bone_offset: Option<Vec3>,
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
    pub(super) hands_filter: String,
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
    rig_key: Option<(String, Option<String>, WeaponBackdrop)>,
    rig_error: Option<String>,
    uploaded: bool,
    /// Dirty key avoiding redundant CPU skinning + GPU vertex uploads when pose/sim inputs are unchanged.
    last_pose_key: Option<(Option<String>, u32, u32, [u32; 7], [u32; 3], bool)>,
    tex_tx: Sender<(String, Result<TexImage, String>)>,
    tex_rx: Receiver<(String, Result<TexImage, String>)>,
    tex_requested: HashSet<String>,
    images: Option<Arc<Catalog>>,
    /// Cached model candidates refreshed only when `models.preview_key()` changes (avoids per-frame rebuilds).
    pub(super) cached_cands: Vec<crate::modeltab::PreviewModel>,
    pub(super) cached_cand_names: Vec<String>,
    cached_cands_key: Option<usize>,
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
            backdrop: WeaponBackdrop::RangeGridRoom,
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
            hands_filter: String::new(),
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
            camera: Camera { yaw: std::f32::consts::PI, pitch: 0.02, dist: 14.0, target: Vec3::new(14.0, 0.0, 0.0), radius: 24.0 },
            rig: None,
            rig_key: None,
            rig_error: None,
            uploaded: false,
            last_pose_key: None,
            tex_tx,
            tex_rx,
            tex_requested: HashSet::new(),
            images: None,
            cached_cands: Vec::new(),
            cached_cand_names: Vec::new(),
            cached_cands_key: None,
        }
    }
}

impl WeaponState {
    pub(super) fn refresh_candidates(&mut self, models: &crate::modeltab::ModelTab) {
        let key = models.preview_key();
        if self.cached_cands_key == Some(key) {
            return;
        }
        self.cached_cands_key = Some(key);
        self.cached_cands = models.preview_models();
        self.cached_cand_names = self.cached_cands.iter().map(|c| c.name.clone()).collect();
    }

    pub(super) fn default_viewhands(&self, stock: Option<&str>) -> Option<String> {
        let refs: Vec<&str> = self.cached_cand_names.iter().map(String::as_str).collect();
        find_base_viewhands(&refs, stock).map(str::to_string)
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
        self.cached_cands.clear();
        self.cached_cand_names.clear();
        self.cached_cands_key = None;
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
            viewhands_override: bundle.hand_model.clone(),
            ..Default::default()
        };
        self.sim.reset(&self.stats);
        self.active_slot = bundle.anims.iter().find(|a| a.slot.contains("IDLE")).or_else(|| bundle.anims.first()).map(|a| a.slot.clone());
        self.active_anim_name = self.active_slot.as_deref().and_then(|s| self.effective_anim_name(&bundle, s));
        self.anim_frame = 0.0;
        self.selected_bone = None;
        self.rig_error = None;
        self.invalidate_rig();
    }

    pub(super) fn reset_camera_for_mode(&mut self) {
        match self.camera_mode {
            WeaponCameraMode::FirstPerson => {
                // CoD viewmodel space: +X forward, +Z up; look downrange from eye origin.
                self.camera.target = Vec3::new(24.0, 0.0, 0.0);
                self.camera.yaw = std::f32::consts::PI;
                self.camera.pitch = 0.0;
                self.camera.dist = 24.0;
                self.camera.radius = 40.0;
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

/// Composes weapon viewmodel + optional viewhands + procedural 3D backdrop into one GPU-ready rig.
pub(super) fn compose_rig(
    weapon_load: PreviewLoad,
    weapon_name: String,
    hands_load: Option<(String, PreviewLoad)>,
    backdrop: WeaponBackdrop,
) -> ComposedRig {
    let mut surfaces = Vec::new();
    let mut surface_tex = Vec::new();
    let mut surface_states = Vec::new();
    let mut surface_env = Vec::new();
    let mut weapon_weights = Vec::new();
    let mut hands_weights = Vec::new();

    // 1. Optional procedural 3D background first (unskinned).
    let mut backdrop_verts = 0usize;
    if let Some((bg_model, bg_tex)) = weapon_def::generate_weapon_backdrop(backdrop) {
        for (s, t) in bg_model.surfaces.into_iter().zip(bg_tex) {
            backdrop_verts += 1;
            surfaces.push(s);
            surface_tex.push(t);
            surface_states.push(None);
            surface_env.push(None);
        }
    }

    // 2. Weapon viewmodel surfaces.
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
    weapon_weights.extend(weapon_load.weights);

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

    // Detect optic/iron-sight alignment bone for realistic ADS centering.
    const ADS_TAGS: &[&str] = &["tag_ads", "tag_optic", "tag_red_dot", "tag_scope", "tag_iron", "tag_sight"];
    let ads_bone_offset = ADS_TAGS.iter().find_map(|t| {
        let idx = pose::bone_index(&weapon_load.skel, t)?;
        let bp = weapon_bind.get(idx)?.pos;
        Some(Vec3::new(0.0, -bp.y, -bp.z))
    });

    let surface_visible = vec![true; surfaces.len()];
    let base_model = Model { name: weapon_name.clone(), surfaces };
    let posed_model = base_model.clone();
    ComposedRig {
        base_model,
        posed_model,
        weapon_weights,
        weapon_skel: weapon_load.skel,
        weapon_bind,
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
        ads_bone_offset,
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
) {
    let skin_mats: Vec<pose::Xform> = bind.iter().zip(bones).map(|(b, p)| kick_xf.then(p.then(b.inverse()))).collect();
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
    frame: f32,
    sim: &WeaponSim,
    stats: &WeaponStats,
    offset: [f32; 3],
    fp_mode: bool,
) {
    // Authentic in-game breathing sway (damped while ADSing) + recoil kickback.
    let sway_scale = stats.sway_horiz_scale.unwrap_or(1.0).clamp(0.0, 3.0) * (1.0 - sim.ads_blend * 0.82);
    let sway_y = (sim.time * 1.45).sin() * 0.14 * sway_scale;
    let sway_z = (sim.time * 2.9).sin() * 0.09 * sway_scale;
    let ads_shift = if fp_mode {
        let ads_t = sim.ads_blend * sim.ads_blend * (3.0 - 2.0 * sim.ads_blend);
        let target_ads = rig.ads_bone_offset.unwrap_or(Vec3::new(0.0, 0.25, 0.35));
        target_ads * ads_t
    } else {
        Vec3::ZERO
    };

    let kick_rot = Quat::from_euler(
        glam::EulerRot::YXZ,
        (sim.gun_kick[1] * 0.28).to_radians(),
        (sim.gun_kick[0] * 0.38).to_radians(),
        ((sim.time * 1.45).sin() * 0.35 * sway_scale).to_radians(),
    );
    let kick_pos = Vec3::new(
        offset[0] - sim.gun_kick[2] * 0.14 + ads_shift.x,
        offset[1] + sway_y + ads_shift.y,
        offset[2] + sway_z + ads_shift.z,
    );
    let pov_xf = pose::Xform { rot: kick_rot, pos: kick_pos };

    // Pose viewhands first so mounted weapons track the hands' weapon tag bone.
    let h_bones = rig.hands_skel.as_ref().map(|h_skel| match anim {
        Some(a) => pose::pose(h_skel, a, frame),
        None => rig.hands_bind.clone(),
    });
    let weapon_attach_xf = match (&rig.attach_mode, &h_bones) {
        (AttachMode::MountedBone { hand_idx, weapon_idx, .. }, Some(hb)) => {
            if let (Some(h_mount), Some(w_bind_mount)) = (hb.get(*hand_idx), rig.weapon_bind.get(*weapon_idx)) {
                pov_xf.then(h_mount.then(w_bind_mount.inverse()))
            } else {
                pov_xf
            }
        }
        _ => pov_xf,
    };

    let w_bones = match anim {
        Some(a) => pose::pose(&rig.weapon_skel, a, frame),
        None => rig.weapon_bind.clone(),
    };
    let w_start = rig.backdrop_verts;
    let w_end = rig.hands_base_verts.unwrap_or(rig.base_model.surfaces.len());
    skin_surface_range(&mut rig.posed_model, &rig.base_model, &rig.weapon_weights, &rig.weapon_bind, &w_bones, weapon_attach_xf, w_start..w_end);

    if let (Some(h_start), Some(hb)) = (rig.hands_base_verts, h_bones.as_deref()) {
        let total = rig.base_model.surfaces.len();
        skin_surface_range(&mut rig.posed_model, &rig.base_model, &rig.hands_weights, &rig.hands_bind, hb, pov_xf, h_start..total);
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
            while let Ok(m) = rx.try_recv() {
                msgs.push(m);
            }
            for msg in msgs {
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
        }
        if let Some(rx) = &self.weapons.export_rx {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
            if let Ok(res) = rx.try_recv() {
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

    fn ensure_weapon_rig(&mut self) {
        let Some(bundle) = self.weapons.current_bundle().cloned() else {
            self.weapons.rig = None;
            return;
        };
        let Some(vm_name) = bundle.viewmodels.first().or_else(|| bundle.worldmodels.first()).cloned() else {
            self.weapons.rig = None;
            self.weapons.rig_error = Some("Weapon has no viewmodel or worldmodel reference.".to_string());
            return;
        };
        self.weapons.refresh_candidates(&self.models);
        // Default to base viewhands (or weapon stock hand model) whenever none is explicitly selected.
        if self.weapons.overrides.viewhands_override.is_none() && !self.weapons.cached_cands.is_empty() {
            if let Some(default_h) = self.weapons.default_viewhands(bundle.hand_model.as_deref()) {
                self.weapons.overrides.viewhands_override = Some(default_h);
            }
        }
        let cands = &self.weapons.cached_cands;
        let hands_name = self.weapons.overrides.viewhands_override.clone();
        let desired_key = (vm_name.clone(), hands_name.clone(), self.weapons.backdrop);
        if self.weapons.rig_key.as_ref() == Some(&desired_key) {
            return;
        }
        let find_cand = |name: &str| {
            let lc = name.to_ascii_lowercase();
            cands.iter().find(|c| c.name.eq_ignore_ascii_case(&lc))
        };
        self.weapons.rig_key = Some(desired_key);
        self.weapons.uploaded = false;
        self.weapons.tex_requested.clear();
        self.weapons.rig_error = None;
        let Some(vm_cand) = find_cand(&vm_name) else {
            self.weapons.rig = None;
            self.weapons.rig_error = Some(format!("Model '{vm_name}' not indexed yet — click Scan models in Rig & Anims."));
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
        let hands_load = hands_name.as_deref().and_then(|hn| {
            let c = find_cand(hn)?;
            self.models.load_preview(c).ok().map(|l| (hn.to_string(), l))
        });
        let composed = compose_rig(vm_load, vm_name, hands_load, self.weapons.backdrop);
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
        let mut wanted: Vec<String> = rig
            .surface_tex
            .iter()
            .flat_map(|t| [&t.color, &t.normal, &t.spec])
            .flatten()
            .map(|n| n.to_ascii_lowercase())
            .collect();
        wanted.sort();
        wanted.dedup();
        wanted.retain(|key| !viewer.has_texture(key) && self.weapons.tex_requested.insert(key.clone()));
        if wanted.is_empty() {
            return;
        }
        if let Some(ifs) = &ifs_store {
            wanted.sort_by_key(|k| {
                let clean = k.strip_prefix(',').unwrap_or(k);
                ifs.resolve_image(clean).map_or(usize::MAX, |(a, _)| a)
            });
        }
        let (tx, ctx) = (self.weapons.tex_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            for key in wanted {
                let r = modeltex::load_image_or_ifs(images.as_deref(), ifs_store.as_deref(), &key)
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send((key, r));
                ctx.request_repaint();
            }
        });
    }

    pub(super) fn weapons_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.poll_weapons(&ctx);
        self.models.poll_background(&ctx);
        if self.root.is_none() {
            crate::app::assetlist::empty_folder_state(ui, "Weapons");
            return;
        }
        if self.weapons.catalog.is_none() && self.weapons.rx.is_none() && self.weapons.for_root != self.root {
            self.start_weapon_scan();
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
                    self.weapons.camera_mode = WeaponCameraMode::Orbit;
                    self.weapons.reset_camera_for_mode();
                }
                let ads_on = self.weapons.sim.ads_target > 0.5;
                if ui.selectable_label(ads_on, "ADS").on_hover_text("Simulate hip <-> ADS zoom using fAdsZoomFov & iAdsTransInTime").clicked() {
                    self.weapons.sim.ads_target = if ads_on { 0.0 } else { 1.0 };
                }
                if ui.button("Fire").clicked() {
                    self.weapons.sim.fire_once(&self.weapons.stats);
                }
                if ui.button("Burst 3").clicked() {
                    self.weapons.sim.trigger_burst(3);
                }
                if ui.button("Reload").clicked() {
                    self.weapons.sim.start_reload(&self.weapons.stats);
                }
                // One-click operator viewhands swapper right on the viewport toolbar (Base viewhands default).
                let vh_label = self
                    .weapons
                    .overrides
                    .viewhands_override
                    .as_deref()
                    .map(|n| if is_base_viewhands_name(n) { format!("Hands: {n} [Base]") } else { format!("Hands: {n}") })
                    .unwrap_or_else(|| "Hands: None".to_string());
                self.weapons.refresh_candidates(&self.models);
                let mut picked_hands: Option<Option<String>> = None;
                egui::ComboBox::from_id_salt("weap_toolbar_hands").selected_text(vh_label).show_ui(ui, |ui| {
                    if ui.selectable_label(self.weapons.overrides.viewhands_override.is_none(), "None (weapon only)").clicked() {
                        picked_hands = Some(None);
                    }
                    for name in self.weapons.cached_cand_names.iter().filter(|n| is_viewhands_name(n)).take(120) {
                        let tag = if is_base_viewhands_name(name) {
                            format!("{name} [Base]")
                        } else {
                            name.clone()
                        };
                        let sel = self.weapons.overrides.viewhands_override.as_deref().is_some_and(|h| h.eq_ignore_ascii_case(name));
                        if ui.selectable_label(sel, tag).clicked() {
                            picked_hands = Some(Some(name.clone()));
                        }
                    }
                });
                if let Some(choice) = picked_hands {
                    self.weapons.overrides.viewhands_override = choice;
                    self.weapons.invalidate_rig();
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
                || self.weapons.sim.view_kick.iter().any(|v| v.abs() > 0.01);
            if sim_active || self.weapons.camera_mode == WeaponCameraMode::FirstPerson {
                self.weapons.sim.step(dt, &self.weapons.stats);
            }
            if sim_active {
                ctx.request_repaint();
            } else if self.weapons.camera_mode == WeaponCameraMode::FirstPerson {
                // Smooth ~60 Hz breathing sway without uncapped idle GPU spin.
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
            }

            // Advance active XAnim.
            if let Some(a) = &active_anim {
                let last = (a.num_frames as f32).max(1.0);
                if self.weapons.anim_playing {
                    self.weapons.anim_frame += dt * a.frame_rate * self.weapons.anim_speed;
                    if self.weapons.anim_frame > last {
                        if self.weapons.anim_looping {
                            self.weapons.anim_frame %= last;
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
            viewer::camera_input(ui, &resp, rect.height(), &mut self.weapons.camera, self.settings.camera_style, 1.0);

            if self.weapons.viewer.is_none() {
                self.weapons.viewer = self.wgpu_state.as_ref().map(Viewer::new);
                if let Some(v) = &mut self.weapons.viewer {
                    v.set_chrome(&self.render_chrome);
                }
                self.weapons.uploaded = false;
            }
            self.weapons.images = self.models.images();
            self.poll_weapon_textures(&ctx);

            let eff_fov = self.weapons.sim.current_fov(self.weapons.overrides.hip_fov, &self.weapons.stats);
            let mut tex = None;
            if let (Some(v), Some(rig)) = (&mut self.weapons.viewer, &mut self.weapons.rig) {
                v.set_backend(self.settings.renderer);
                v.set_fov_deg(eff_fov);
                v.set_grid(self.weapons.show_grid, 16.0, 256.0);
                let sky = match self.weapons.backdrop {
                    WeaponBackdrop::StudioCyclorama => Some(([0.16, 0.18, 0.22], [0.08, 0.09, 0.11])),
                    WeaponBackdrop::RangeGridRoom => Some(([0.10, 0.12, 0.15], [0.06, 0.07, 0.09])),
                    WeaponBackdrop::ClearDark => None,
                };
                v.set_studio_sky(sky);
                if !self.weapons.uploaded {
                    v.set_model(Some(&rig.base_model), &rig.surface_tex, &rig.surface_states, &rig.surface_env);
                    self.weapons.uploaded = true;
                    self.weapons.last_pose_key = None;
                }
                let fp = self.weapons.camera_mode == WeaponCameraMode::FirstPerson;
                let pose_key = (
                    self.weapons.active_anim_name.clone(),
                    self.weapons.anim_frame.to_bits(),
                    self.weapons.sim.ads_blend.to_bits(),
                    [
                        self.weapons.sim.gun_kick[0].to_bits(),
                        self.weapons.sim.gun_kick[1].to_bits(),
                        self.weapons.sim.gun_kick[2].to_bits(),
                        self.weapons.sim.view_kick[0].to_bits(),
                        self.weapons.sim.view_kick[1].to_bits(),
                        if fp { self.weapons.sim.time.to_bits() } else { 0 },
                        self.weapons.sim.reload_timer.to_bits(),
                    ],
                    self.weapons.overrides.viewmodel_offset.map(f32::to_bits),
                    fp,
                );
                if self.weapons.last_pose_key.as_ref() != Some(&pose_key) {
                    apply_rig_pose(
                        rig,
                        active_anim.as_ref(),
                        self.weapons.anim_frame,
                        &self.weapons.sim,
                        &self.weapons.stats,
                        self.weapons.overrides.viewmodel_offset,
                        fp,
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
                    viewer::draw_orientation_triad(painter, rect, &self.weapons.camera, &self.theme.markers);
                }
                None => {
                    painter.rect_filled(rect, 0.0, crate::app::extras::rgb(self.theme.markers.viewport_bg));
                    let msg = self
                        .weapons
                        .rig_error
                        .as_deref()
                        .unwrap_or(if self.weapons.selected.is_none() { "Select a weapon on the left to launch the viewmodel simulator." } else { "The GPU renderer is not available." });
                    painter.text(rect.center(), egui::Align2::CENTER_CENTER, msg, egui::FontId::proportional(14.0), crate::app::extras::col(tcols.weak_text));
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
