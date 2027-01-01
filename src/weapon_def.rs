//! Pure-Rust weapon definition decoding, part classification, procedural 3D weapon
//! studio/range backdrops, rig override profiles (JSON), and real-time recoil/ADS simulation.
//!
//! Grounded directly in `tools/data/weapon_fields.tsv` (400 mapped IW4 / QA / CoDOL v461 fields).
//! Every attribute carries its exact offset and [`FieldConfidence`] — unmapped fields are never
//! fabricated.

use crate::model::{Model, Surface, Vertex};
use crate::modelindex::SurfaceTextures;
use crate::platform;
use crate::zone::cursor::{le_f32, le_i32, le_u16};
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::OnceLock;

const WEAPON_FIELDS_TSV: &str = include_str!("../tools/data/weapon_fields.tsv");

/// Known binary weapon record layouts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeaponLayout {
    /// Call of Duty Online 3.19 (v461), 4,124 bytes.
    Codol319,
    /// Call of Duty Online QA 3.3.3.3 (v423), 3,624 bytes.
    CodolQa,
    /// Modern Warfare 2 (IW4, v276), 1,784 bytes.
    Iw4,
}

impl WeaponLayout {
    pub const SIZE_319: usize = 4124;
    pub const SIZE_QA: usize = 3624;
    pub const SIZE_IW4: usize = 1784;

    #[must_use]
    pub const fn from_record_len(len: usize) -> Option<Self> {
        match len {
            Self::SIZE_319 => Some(Self::Codol319),
            Self::SIZE_QA => Some(Self::CodolQa),
            Self::SIZE_IW4 => Some(Self::Iw4),
            _ => None,
        }
    }

    #[must_use]
    pub const fn record_len(self) -> usize {
        match self {
            Self::Codol319 => Self::SIZE_319,
            Self::CodolQa => Self::SIZE_QA,
            Self::Iw4 => Self::SIZE_IW4,
        }
    }

    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Codol319 => "codol-3.19",
            Self::CodolQa => "codol-qa",
            Self::Iw4 => "iw4",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Codol319 => "CoDOL 3.19 (v461)",
            Self::CodolQa => "CoDOL QA (v423)",
            Self::Iw4 => "MW2 (IW4)",
        }
    }

    /// Stable 1-byte tag used in compact metadata caches.
    #[must_use]
    pub const fn tag(self) -> u8 {
        match self {
            Self::Codol319 => 1,
            Self::CodolQa => 2,
            Self::Iw4 => 3,
        }
    }

    #[must_use]
    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            1 => Some(Self::Codol319),
            2 => Some(Self::CodolQa),
            3 => Some(Self::Iw4),
            _ => None,
        }
    }
}

/// Verification status of a decoded field offset in the active layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldConfidence {
    /// Alignment score >= 0.85 (or native IW4 schema offset).
    Verified,
    /// Alignment score present but < 0.85; treat as advisory.
    Partial,
    /// No verified offset for this layout.
    Unmapped,
}

impl FieldConfidence {
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Verified => "VERIFIED",
            Self::Partial => "PARTIAL",
            Self::Unmapped => "UNMAPPED",
        }
    }
}

/// Logical inspector grouping for weapon attributes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WeaponAttrCategory {
    Timing,
    AdsOptics,
    Damage,
    RecoilKick,
    SwayJitter,
    Ammo,
    Movement,
    Flags,
    Other,
}

impl WeaponAttrCategory {
    pub const ALL: [Self; 9] = [
        Self::Timing,
        Self::AdsOptics,
        Self::RecoilKick,
        Self::SwayJitter,
        Self::Damage,
        Self::Ammo,
        Self::Movement,
        Self::Flags,
        Self::Other,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Timing => "Timing & Reloads",
            Self::AdsOptics => "ADS & Optics",
            Self::RecoilKick => "Recoil & Gun/View Kick",
            Self::SwayJitter => "Sway, Spread & Headshake",
            Self::Damage => "Damage & Ballistics",
            Self::Ammo => "Ammo & Magazine",
            Self::Movement => "Movement",
            Self::Flags => "Flags",
            Self::Other => "Other",
        }
    }
}

/// Strictly typed scalar value read from a weapon record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WeaponAttrValue {
    Int(i32),
    Float(f32),
    Bool(bool),
}

impl WeaponAttrValue {
    #[must_use]
    pub fn as_f32(self) -> f32 {
        match self {
            Self::Int(v) => v as f32,
            Self::Float(v) => v,
            Self::Bool(v) => if v { 1.0 } else { 0.0 },
        }
    }

    #[must_use]
    pub fn format(self, unit: &str) -> String {
        let base = match self {
            Self::Int(v) => format!("{v}"),
            Self::Float(v) => format!("{v:.3}"),
            Self::Bool(v) => if v { "true" } else { "false" }.to_string(),
        };
        if unit.is_empty() { base } else { format!("{base} {unit}") }
    }
}

/// One decoded attribute with provenance metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct WeaponAttr {
    pub name: &'static str,
    pub category: WeaponAttrCategory,
    pub value: WeaponAttrValue,
    pub unit: &'static str,
    pub offset: Option<usize>,
    pub confidence: FieldConfidence,
}

#[derive(Clone, Copy, Debug)]
struct FieldSpec {
    name: &'static str,
    ty: &'static str,
    iw4_off: Option<usize>,
    qa_off: Option<usize>,
    qa_score: f32,
    v319_off: Option<usize>,
    v319_score: f32,
}

fn parse_field_specs() -> Vec<FieldSpec> {
    let parse_usize = |s: &str| s.trim().parse::<usize>().ok();
    let parse_f32 = |s: &str| s.trim().parse::<f32>().unwrap_or(0.0);
    WEAPON_FIELDS_TSV
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut cols = line.split('\t');
            let iw4 = cols.next()?;
            let name = cols.next()?;
            let ty = cols.next()?;
            let qa = cols.next().unwrap_or("");
            let qa_s = cols.next().unwrap_or("");
            let c319 = cols.next().unwrap_or("");
            let c319_s = cols.next().unwrap_or("");
            if ty.ends_with('*') || ty.contains('[') {
                return None;
            }
            Some(FieldSpec {
                name,
                ty: ty.trim(),
                iw4_off: parse_usize(iw4),
                qa_off: parse_usize(qa),
                qa_score: parse_f32(qa_s),
                v319_off: parse_usize(c319),
                v319_score: parse_f32(c319_s),
            })
        })
        .collect()
}

fn field_specs() -> &'static [FieldSpec] {
    static SPECS: OnceLock<Vec<FieldSpec>> = OnceLock::new();
    SPECS.get_or_init(parse_field_specs)
}

fn classify_field(name: &str, ty: &str) -> (WeaponAttrCategory, &'static str) {
    let lower = name.to_ascii_lowercase();
    if ty == "bool" {
        return (WeaponAttrCategory::Flags, "");
    }
    if lower.contains("kick") || lower.contains("recoil") {
        let unit = if lower.contains("speed") { "°/s" } else if lower.contains("angle") || lower.contains("pitch") || lower.contains("yaw") { "°" } else { "" };
        return (WeaponAttrCategory::RecoilKick, unit);
    }
    if lower.contains("sway") || lower.contains("bob") || lower.contains("spread") || lower.contains("jitter") || lower.contains("scatter") {
        return (WeaponAttrCategory::SwayJitter, if lower.contains("rate") || lower.contains("speed") { "/s" } else { "°" });
    }
    if lower.contains("ads") && (lower.contains("fov") || lower.contains("dof") || lower.contains("zoom") || lower.contains("crosshair")) {
        let unit = if lower.contains("fov") { "°" } else { "" };
        return (WeaponAttrCategory::AdsOptics, unit);
    }
    if lower.contains("time") || lower.contains("delay") || lower.contains("length") {
        let unit = if ty == "float" { "s" } else { "ms" };
        return (WeaponAttrCategory::Timing, unit);
    }
    if lower.contains("damage") {
        return (WeaponAttrCategory::Damage, "hp");
    }
    if lower.contains("clip") || lower.contains("ammo") {
        return (WeaponAttrCategory::Ammo, "");
    }
    if lower.contains("speed") || lower.contains("movespeed") {
        return (WeaponAttrCategory::Movement, "×");
    }
    (WeaponAttrCategory::Other, "")
}

fn read_scalar(record: &[u8], offset: usize, ty: &str) -> Option<WeaponAttrValue> {
    match ty {
        "float" => {
            let v = le_f32(record, offset)?;
            v.is_finite().then_some(WeaponAttrValue::Float(v))
        }
        "bool" => record.get(offset).map(|&b| WeaponAttrValue::Bool(b != 0)),
        "char" | "unsigned char" => record.get(offset).map(|&b| WeaponAttrValue::Int(i32::from(b))),
        "short" | "unsigned short" | "__int16" | "uint16_t" => le_u16(record, offset).map(|v| WeaponAttrValue::Int(i32::from(v))),
        _ => le_i32(record, offset).map(WeaponAttrValue::Int),
    }
}

/// Decoded typed statistics for one weapon record.
#[derive(Clone, Debug, Default)]
pub struct WeaponStats {
    pub layout: Option<WeaponLayout>,
    pub fire_time_ms: Option<i32>,
    pub fire_delay_ms: Option<i32>,
    pub hold_fire_ms: Option<i32>,
    pub fire_anim_length_ms: Option<i32>,
    pub reload_time_ms: Option<i32>,
    pub reload_empty_ms: Option<i32>,
    pub reload_add_ms: Option<i32>,
    pub reload_start_ms: Option<i32>,
    pub reload_start_add_ms: Option<i32>,
    pub reload_end_ms: Option<i32>,
    pub rechamber_ms: Option<i32>,
    pub rechamber_bolt_ms: Option<i32>,
    pub raise_ms: Option<i32>,
    pub first_raise_ms: Option<i32>,
    pub alt_raise_ms: Option<i32>,
    pub drop_ms: Option<i32>,
    pub alt_drop_ms: Option<i32>,
    pub sprint_in_ms: Option<i32>,
    pub sprint_loop_ms: Option<i32>,
    pub sprint_out_ms: Option<i32>,
    pub ads_in_ms: Option<i32>,
    pub ads_out_ms: Option<i32>,
    pub ads_zoom_fov: Option<f32>,
    pub clip_size: Option<i32>,
    pub start_ammo: Option<i32>,
    pub max_ammo: Option<i32>,
    pub damage: Option<i32>,
    pub player_damage: Option<i32>,
    pub min_damage: Option<i32>,
    pub ads_gun_kick_pitch: [Option<f32>; 2],
    pub ads_gun_kick_yaw: [Option<f32>; 2],
    pub ads_gun_kick_accel: Option<f32>,
    pub ads_gun_kick_speed_max: Option<f32>,
    pub ads_gun_kick_speed_decay: Option<f32>,
    pub ads_gun_kick_static_decay: Option<f32>,
    pub hip_gun_kick_pitch: [Option<f32>; 2],
    pub hip_gun_kick_yaw: [Option<f32>; 2],
    pub hip_gun_kick_accel: Option<f32>,
    pub hip_gun_kick_speed_max: Option<f32>,
    pub hip_gun_kick_speed_decay: Option<f32>,
    pub hip_gun_kick_static_decay: Option<f32>,
    pub ads_view_kick_pitch_max: Option<f32>,
    pub ads_view_kick_yaw: [Option<f32>; 2],
    pub ads_view_kick_center_speed: Option<f32>,
    pub hip_view_kick_pitch_max: Option<f32>,
    pub hip_view_kick_yaw: [Option<f32>; 2],
    pub hip_view_kick_center_speed: Option<f32>,
    pub ads_spread: Option<f32>,
    pub hip_spread_stand_min: Option<f32>,
    pub hip_spread_stand_max: Option<f32>,
    pub horiz_view_jitter: Option<f32>,
    pub vert_view_jitter: Option<f32>,
    pub sway_horiz_scale: Option<f32>,
    pub ads_sway_lerp_speed: Option<f32>,
    pub move_speed_scale: Option<f32>,
    pub ads_move_speed_scale: Option<f32>,
    pub attrs: Vec<WeaponAttr>,
}

impl WeaponStats {
    /// Encodes all non-zero decoded scalar fields as compact `(field_spec_idx, raw_bits)` pairs
    /// so weapon attributes survive warm metadata cache reloads without storing 4 KB raw blobs.
    #[must_use]
    pub fn to_compact_attrs(&self) -> (Option<u8>, Vec<(u16, u32)>) {
        let Some(layout) = self.layout else {
            return (None, Vec::new());
        };
        let specs = field_specs();
        let mut out = Vec::new();
        for attr in &self.attrs {
            let bits = match attr.value {
                WeaponAttrValue::Int(v) => v as u32,
                WeaponAttrValue::Float(v) => v.to_bits(),
                WeaponAttrValue::Bool(b) => u32::from(b),
            };
            if bits == 0 {
                continue;
            }
            if let Some(idx) = specs.iter().position(|s| s.name == attr.name)
                && let Ok(idx_u16) = u16::try_from(idx)
            {
                out.push((idx_u16, bits));
            }
        }
        (Some(layout.tag()), out)
    }

    /// Reconstructs full [`WeaponStats`] from compact cached `(field_spec_idx, raw_bits)` pairs.
    #[must_use]
    pub fn from_compact_attrs(layout_tag: Option<u8>, compact: &[(u16, u32)]) -> Self {
        let Some(layout) = layout_tag.and_then(WeaponLayout::from_tag) else {
            return Self::default();
        };
        let specs = field_specs();
        let mut by_idx = std::collections::HashMap::with_capacity(compact.len());
        for &(idx, bits) in compact {
            by_idx.insert(idx as usize, bits);
        }
        let mut attrs = Vec::new();
        for (idx, spec) in specs.iter().enumerate() {
            let (off, score) = match layout {
                WeaponLayout::Codol319 => (spec.v319_off, spec.v319_score),
                WeaponLayout::CodolQa => (spec.qa_off, spec.qa_score),
                WeaponLayout::Iw4 => (spec.iw4_off, 1.0),
            };
            let Some(offset) = off else { continue };
            let bits = by_idx.get(&idx).copied().unwrap_or(0);
            let value = match spec.ty {
                "float" => {
                    let v = f32::from_bits(bits);
                    if !v.is_finite() {
                        continue;
                    }
                    WeaponAttrValue::Float(v)
                }
                "bool" => WeaponAttrValue::Bool(bits != 0),
                _ => WeaponAttrValue::Int(bits as i32),
            };
            let confidence = if score >= 0.85 {
                FieldConfidence::Verified
            } else {
                FieldConfidence::Partial
            };
            let (category, unit) = classify_field(spec.name, spec.ty);
            attrs.push(WeaponAttr {
                name: spec.name,
                category,
                value,
                unit,
                offset: Some(offset),
                confidence,
            });
        }
        Self::from_layout_attrs(layout, attrs)
    }

    fn from_layout_attrs(layout: WeaponLayout, attrs: Vec<WeaponAttr>) -> Self {
        let get_i = |name: &str| {
            attrs.iter().find(|a| a.name == name).and_then(|a| match a.value {
                WeaponAttrValue::Int(v) => Some(v),
                WeaponAttrValue::Float(_) | WeaponAttrValue::Bool(_) => None,
            })
        };
        let get_f = |name: &str| {
            attrs.iter().find(|a| a.name == name).and_then(|a| match a.value {
                WeaponAttrValue::Float(v) => Some(v),
                WeaponAttrValue::Int(_) | WeaponAttrValue::Bool(_) => None,
            })
        };
        Self {
            layout: Some(layout),
            fire_time_ms: get_i("iFireTime"),
            fire_delay_ms: get_i("iFireDelay"),
            hold_fire_ms: get_i("iHoldFireTime"),
            fire_anim_length_ms: get_i("fireAnimLength"),
            reload_time_ms: get_i("iReloadTime"),
            reload_empty_ms: get_i("iReloadEmptyTime"),
            reload_add_ms: get_i("iReloadAddTime"),
            reload_start_ms: get_i("iReloadStartTime"),
            reload_start_add_ms: get_i("iReloadStartAddTime"),
            reload_end_ms: get_i("iReloadEndTime"),
            rechamber_ms: get_i("iRechamberTime"),
            rechamber_bolt_ms: get_i("iRechamberBoltTime"),
            raise_ms: get_i("iRaiseTime"),
            first_raise_ms: get_i("iFirstRaiseTime"),
            alt_raise_ms: get_i("iAltRaiseTime"),
            drop_ms: get_i("iDropTime"),
            alt_drop_ms: get_i("iAltDropTime"),
            sprint_in_ms: get_i("sprintInTime"),
            sprint_loop_ms: get_i("sprintLoopTime"),
            sprint_out_ms: get_i("sprintOutTime"),
            ads_in_ms: get_i("iAdsTransInTime"),
            ads_out_ms: get_i("iAdsTransOutTime"),
            ads_zoom_fov: get_f("fAdsZoomFov"),
            clip_size: get_i("iClipSize"),
            start_ammo: get_i("iStartAmmo"),
            max_ammo: get_i("iMaxAmmo"),
            damage: get_i("damage"),
            player_damage: get_i("playerDamage"),
            min_damage: get_i("minDamage"),
            ads_gun_kick_pitch: [get_f("fAdsGunKickPitchMin"), get_f("fAdsGunKickPitchMax")],
            ads_gun_kick_yaw: [get_f("fAdsGunKickYawMin"), get_f("fAdsGunKickYawMax")],
            ads_gun_kick_accel: get_f("fAdsGunKickAccel"),
            ads_gun_kick_speed_max: get_f("fAdsGunKickSpeedMax"),
            ads_gun_kick_speed_decay: get_f("fAdsGunKickSpeedDecay"),
            ads_gun_kick_static_decay: get_f("fAdsGunKickStaticDecay"),
            hip_gun_kick_pitch: [get_f("fHipGunKickPitchMin"), get_f("fHipGunKickPitchMax")],
            hip_gun_kick_yaw: [get_f("fHipGunKickYawMin"), get_f("fHipGunKickYawMax")],
            hip_gun_kick_accel: get_f("fHipGunKickAccel"),
            hip_gun_kick_speed_max: get_f("fHipGunKickSpeedMax"),
            hip_gun_kick_speed_decay: get_f("fHipGunKickSpeedDecay"),
            hip_gun_kick_static_decay: get_f("fHipGunKickStaticDecay"),
            ads_view_kick_pitch_max: get_f("fAdsViewKickPitchMax"),
            ads_view_kick_yaw: [get_f("fAdsViewKickYawMin"), get_f("fAdsViewKickYawMax")],
            ads_view_kick_center_speed: get_f("fAdsViewKickCenterSpeed"),
            hip_view_kick_pitch_max: get_f("fHipViewKickPitchMax"),
            hip_view_kick_yaw: [get_f("fHipViewKickYawMin"), get_f("fHipViewKickYawMax")],
            hip_view_kick_center_speed: get_f("fHipViewKickCenterSpeed"),
            ads_spread: get_f("fAdsSpread"),
            hip_spread_stand_min: get_f("fHipSpreadStandMin"),
            hip_spread_stand_max: get_f("fHipSpreadStandMax"),
            horiz_view_jitter: get_f("horizViewJitter"),
            vert_view_jitter: get_f("vertViewJitter"),
            sway_horiz_scale: get_f("swayHorizScale"),
            ads_sway_lerp_speed: get_f("adsSwayLerpSpeed"),
            move_speed_scale: get_f("moveSpeedScale"),
            ads_move_speed_scale: get_f("adsMoveSpeedScale"),
            attrs,
        }
    }

    /// Decodes a raw weapon record (CoDOL v461 / QA / IW4) using `weapon_fields.tsv`.
    #[must_use]
    pub fn decode(record: &[u8]) -> Self {
        let Some(layout) = WeaponLayout::from_record_len(record.len()) else {
            return Self::default();
        };
        let mut attrs = Vec::new();
        for spec in field_specs() {
            let (off, score) = match layout {
                WeaponLayout::Codol319 => (spec.v319_off, spec.v319_score),
                WeaponLayout::CodolQa => (spec.qa_off, spec.qa_score),
                WeaponLayout::Iw4 => (spec.iw4_off, 1.0),
            };
            let confidence = match off {
                None => FieldConfidence::Unmapped,
                Some(_) if score >= 0.85 => FieldConfidence::Verified,
                Some(_) => FieldConfidence::Partial,
            };
            let Some(offset) = off else { continue };
            let Some(value) = read_scalar(record, offset, spec.ty) else { continue };
            let (category, unit) = classify_field(spec.name, spec.ty);
            attrs.push(WeaponAttr {
                name: spec.name,
                category,
                value,
                unit,
                offset: Some(offset),
                confidence,
            });
        }
        Self::from_layout_attrs(layout, attrs)
    }

    /// Effective rounds per minute derived from `iFireTime` (plus `iRechamberTime` when `bBoltAction` is true).
    #[must_use]
    pub fn rpm(&self) -> Option<f32> {
        let fire_ms = self.fire_time_ms?;
        let is_bolt = self
            .attrs
            .iter()
            .find(|a| a.name == "bBoltAction")
            .is_some_and(|a| matches!(a.value, WeaponAttrValue::Bool(true)) || a.value.as_f32() > 0.5);
        let rechamber_ms = if is_bolt {
            self.attrs
                .iter()
                .find(|a| a.name == "iRechamberTime")
                .map_or(0, |a| a.value.as_f32().max(0.0) as i32)
        } else {
            0
        };
        let cycle_ms = fire_ms.saturating_add(rechamber_ms);
        (cycle_ms > 0).then_some(60_000.0 / cycle_ms as f32)
    }

    /// Compact JSON representation for `--weaponinfo --json` and LLM/Blender tooling.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut by_cat: Map<String, Value> = Map::new();
        for cat in WeaponAttrCategory::ALL {
            let items: Vec<Value> = self
                .attrs
                .iter()
                .filter(|a| a.category == cat)
                .map(|a| {
                    let val = match a.value {
                        WeaponAttrValue::Int(v) => json!(v),
                        WeaponAttrValue::Float(v) => json!(v),
                        WeaponAttrValue::Bool(v) => json!(v),
                    };
                    json!({
                        "name": a.name,
                        "value": val,
                        "unit": a.unit,
                        "offset": a.offset,
                        "confidence": a.confidence.tag(),
                    })
                })
                .collect();
            if !items.is_empty() {
                by_cat.insert(cat.label().to_string(), Value::Array(items));
            }
        }
        json!({
            "layout": self.layout.map(WeaponLayout::code),
            "rpm": self.rpm(),
            "attr_count": self.attrs.len(),
            "categories": by_cat,
        })
    }
}

/// Functional role of a weapon bone/tag for part-mechanics inspection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeaponPartRole {
    Bolt,
    Slide,
    ChargingHandle,
    Magazine,
    Trigger,
    Muzzle,
    ShellEject,
    Optic,
    Rail,
    Mount,
    Hand,
    Other,
}

impl WeaponPartRole {
    #[must_use]
    pub fn classify(bone_name: &str) -> Self {
        let n = bone_name.to_ascii_lowercase();
        if n.contains("bolt") {
            Self::Bolt
        } else if n.contains("slide") {
            Self::Slide
        } else if n.contains("charge") || n.contains("handle") || n.contains("cock") {
            Self::ChargingHandle
        } else if n.contains("clip") || n.contains("mag") || n.contains("ammo") || n.contains("drum") {
            Self::Magazine
        } else if n.contains("trigger") || n.contains("hammer") {
            Self::Trigger
        } else if n.contains("flash") || n.contains("muzzle") || n.contains("silencer") || n.contains("barrel") {
            Self::Muzzle
        } else if n.contains("brass") || n.contains("eject") || n.contains("shell") {
            Self::ShellEject
        } else if n.contains("scope") || n.contains("sight") || n.contains("optic") || n.contains("reflex") || n.contains("reddot") {
            Self::Optic
        } else if n.contains("rail") || n.contains("bipod") || n.contains("laser") || n.contains("grip") {
            Self::Rail
        } else if n.contains("tag_weapon") || n.contains("j_gun") || n.contains("tag_view") || n.contains("tag_ads") {
            Self::Mount
        } else if n.contains("wrist") || n.contains("elbow") || n.contains("finger") || n.contains("thumb") || n.contains("shoulder") {
            Self::Hand
        } else {
            Self::Other
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Bolt => "Bolt",
            Self::Slide => "Slide",
            Self::ChargingHandle => "Charging handle",
            Self::Magazine => "Magazine",
            Self::Trigger => "Trigger",
            Self::Muzzle => "Muzzle",
            Self::ShellEject => "Shell eject",
            Self::Optic => "Optic / Sight",
            Self::Rail => "Rail / Attachment",
            Self::Mount => "Mount tag",
            Self::Hand => "Viewhand",
            Self::Other => "Bone",
        }
    }
}

/// Non-destructive, JSON-round-trippable rig override profile for porting/Blender/LLM workflows.
#[derive(Clone, Debug, PartialEq)]
pub struct WeaponRigOverrides {
    pub weapon: String,
    pub viewhands_override: Option<String>,
    pub anim_overrides: BTreeMap<String, String>,
    pub hidden_tags: BTreeSet<String>,
    pub viewmodel_offset: [f32; 3],
    /// World / hip camera FOV (degrees, CoD 4:3 Hor+ `cg_fov`).
    pub hip_fov: f32,
    /// First-person viewmodel & viewhands FOV (degrees, retail default `65.0°`).
    pub viewmodel_fov: f32,
    /// When true, FOV sliders and FP scroll-wheel FOV changes are locked to prevent accidental drift.
    pub fov_locked: bool,
}

impl Default for WeaponRigOverrides {
    fn default() -> Self {
        Self {
            weapon: String::new(),
            viewhands_override: None,
            anim_overrides: BTreeMap::new(),
            hidden_tags: BTreeSet::new(),
            viewmodel_offset: [0.0; 3],
            hip_fov: 65.0,
            viewmodel_fov: 65.0,
            fov_locked: true,
        }
    }
}

impl WeaponRigOverrides {
    #[must_use]
    pub fn to_json_pretty(&self) -> String {
        let obj = json!({
            "schema": "atlas-weapon-profile-v1",
            "weapon": self.weapon,
            "viewhands_override": self.viewhands_override,
            "anim_overrides": self.anim_overrides,
            "hidden_tags": self.hidden_tags.iter().collect::<Vec<_>>(),
            "viewmodel_offset": self.viewmodel_offset,
            "hip_fov": self.hip_fov,
            "viewmodel_fov": self.viewmodel_fov,
            "fov_locked": self.fov_locked,
        });
        serde_json::to_string_pretty(&obj).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn from_json_str(text: &str) -> Result<Self> {
        let v: Value = serde_json::from_str(text).context("parsing weapon rig profile JSON")?;
        let obj = v.as_object().context("weapon profile must be a JSON object")?;
        let mut out = Self::default();
        if let Some(w) = obj.get("weapon").and_then(Value::as_str) {
            out.weapon = w.to_string();
        }
        out.viewhands_override = obj
            .get("viewhands_override")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(map) = obj.get("anim_overrides").and_then(Value::as_object) {
            for (k, val) in map {
                if let Some(name) = val.as_str().filter(|s| !s.is_empty()) {
                    out.anim_overrides.insert(k.clone(), name.to_string());
                }
            }
        }
        if let Some(arr) = obj.get("hidden_tags").and_then(Value::as_array) {
            for item in arr {
                if let Some(t) = item.as_str().filter(|s| !s.is_empty()) {
                    out.hidden_tags.insert(t.to_string());
                }
            }
        }
        if let Some(arr) = obj.get("viewmodel_offset").and_then(Value::as_array)
            && arr.len() == 3
        {
            out.viewmodel_offset = [
                arr.first().and_then(Value::as_f64).unwrap_or(0.0) as f32,
                arr.get(1).and_then(Value::as_f64).unwrap_or(0.0) as f32,
                arr.get(2).and_then(Value::as_f64).unwrap_or(0.0) as f32,
            ];
        }
        if let Some(fov) = obj.get("hip_fov").and_then(Value::as_f64) {
            out.hip_fov = (fov as f32).clamp(35.0, 120.0);
        }
        if let Some(vfov) = obj.get("viewmodel_fov").and_then(Value::as_f64) {
            out.viewmodel_fov = (vfov as f32).clamp(35.0, 110.0);
        }
        if let Some(locked) = obj.get("fov_locked").and_then(Value::as_bool) {
            out.fov_locked = locked;
        }
        Ok(out)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, self.to_json_pretty())
            .with_context(|| format!("writing {}", path.display()))
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))?;
        Self::from_json_str(&text)
    }

    /// Resolves a profile path inside a workspace's `ported/weapons/` directory.
    #[must_use]
    pub fn profile_rel_path(weapon_name: &str) -> String {
        let safe = platform::normalize_virtual_path(weapon_name).replace('/', "_");
        format!("ported/weapons/{safe}.weapon-profile.json")
    }
}

/// Real-time spring-damper simulation state for fire/burst/reload/ADS/recoil/headshake preview.
#[derive(Clone, Debug)]
pub struct WeaponSim {
    pub ads_target: f32,
    pub ads_blend: f32,
    pub ammo: i32,
    pub clip_size: i32,
    pub fire_cooldown: f32,
    pub burst_left: u32,
    pub reload_timer: f32,
    pub reload_duration: f32,
    /// Gun kick displacement `[pitch_deg, yaw_deg, kickback_units]`.
    pub gun_kick: [f32; 3],
    pub gun_vel: [f32; 3],
    /// View/camera kick `[pitch_deg, yaw_deg]`.
    pub view_kick: [f32; 2],
    /// Headshake impulse `[pitch_deg, yaw_deg]`.
    pub head_shake: [f32; 2],
    pub muzzle_flash_timer: f32,
    pub shell_eject_count: u32,
    pub shots_fired: u32,
    pub time: f32,
    rng_state: u32,
}

impl Default for WeaponSim {
    fn default() -> Self {
        Self {
            ads_target: 0.0,
            ads_blend: 0.0,
            ammo: 30,
            clip_size: 30,
            fire_cooldown: 0.0,
            burst_left: 0,
            reload_timer: 0.0,
            reload_duration: 0.0,
            gun_kick: [0.0; 3],
            gun_vel: [0.0; 3],
            view_kick: [0.0; 2],
            head_shake: [0.0; 2],
            muzzle_flash_timer: 0.0,
            shell_eject_count: 0,
            shots_fired: 0,
            time: 0.0,
            rng_state: 0xC0D0_4610,
        }
    }
}

impl WeaponSim {
    pub fn sync_clip(&mut self, stats: &WeaponStats) {
        let clip = stats.clip_size.unwrap_or(30).max(1);
        if clip != self.clip_size {
            self.clip_size = clip;
            self.ammo = clip;
        }
    }

    fn next_rand_signed(&mut self) -> f32 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng_state = x;
        ((x as f32) / (u32::MAX as f32)) * 2.0 - 1.0
    }

    fn rand_range(&mut self, pair: [Option<f32>; 2], fallback: [f32; 2]) -> f32 {
        let lo = pair[0].unwrap_or(fallback[0]);
        let hi = pair[1].unwrap_or(fallback[1]);
        let t = (self.next_rand_signed() + 1.0) * 0.5;
        lo + (hi - lo) * t
    }

    pub fn trigger_burst(&mut self, shots: u32) {
        self.burst_left = self.burst_left.max(shots);
    }

    pub fn start_reload(&mut self, stats: &WeaponStats) {
        let empty = self.ammo <= 0;
        let ms = if empty {
            stats.reload_empty_ms.or(stats.reload_time_ms)
        } else {
            stats.reload_time_ms
        }
        .unwrap_or(2000)
        .max(200);
        self.reload_duration = ms as f32 / 1000.0;
        self.reload_timer = self.reload_duration;
        self.burst_left = 0;
    }

    pub fn reset(&mut self, stats: &WeaponStats) {
        let clip = stats.clip_size.unwrap_or(30).max(1);
        *self = Self {
            ammo: clip,
            clip_size: clip,
            ..Self::default()
        };
    }

    /// Fires a single shot immediately (returns `true` if a round fired).
    pub fn fire_once(&mut self, stats: &WeaponStats) -> bool {
        if self.reload_timer > 0.0 || self.ammo <= 0 {
            return false;
        }
        self.ammo -= 1;
        self.shots_fired += 1;
        self.shell_eject_count += 1;
        self.muzzle_flash_timer = 0.045;
        let fire_ms = stats.fire_time_ms.unwrap_or(95).max(20);
        self.fire_cooldown = fire_ms as f32 / 1000.0;

        let ads = self.ads_blend;
        let gp = (1.0 - ads) * self.rand_range(stats.hip_gun_kick_pitch, [0.4, 0.9])
            + ads * self.rand_range(stats.ads_gun_kick_pitch, [0.25, 0.65]);
        let gy = (1.0 - ads) * self.rand_range(stats.hip_gun_kick_yaw, [-0.5, 0.5])
            + ads * self.rand_range(stats.ads_gun_kick_yaw, [-0.3, 0.3]);
        self.gun_vel[0] += gp * 18.0;
        self.gun_vel[1] += gy * 14.0;
        self.gun_vel[2] += if ads > 0.5 { 18.0 } else { 28.0 };

        let vp_max = (1.0 - ads) * stats.hip_view_kick_pitch_max.unwrap_or(1.4)
            + ads * stats.ads_view_kick_pitch_max.unwrap_or(0.9);
        let vy = (1.0 - ads) * self.rand_range(stats.hip_view_kick_yaw, [-0.45, 0.45])
            + ads * self.rand_range(stats.ads_view_kick_yaw, [-0.3, 0.3]);
        self.view_kick[0] = (self.view_kick[0] + vp_max * 0.65).clamp(-15.0, 15.0);
        self.view_kick[1] = (self.view_kick[1] + vy).clamp(-12.0, 12.0);

        let hj = stats.horiz_view_jitter.unwrap_or(0.35);
        let vj = stats.vert_view_jitter.unwrap_or(0.35);
        self.head_shake[0] += self.next_rand_signed() * vj * 1.4;
        self.head_shake[1] += self.next_rand_signed() * hj * 1.4;
        true
    }

    /// Advances simulation by `dt` seconds.
    pub fn step(&mut self, dt: f32, stats: &WeaponStats) {
        let dt = dt.clamp(0.0, 0.05);
        self.time += dt;
        self.muzzle_flash_timer = (self.muzzle_flash_timer - dt).max(0.0);
        self.fire_cooldown = (self.fire_cooldown - dt).max(0.0);

        // ADS transition using real iAdsTransInTime / iAdsTransOutTime.
        let ads_ms = if self.ads_target > self.ads_blend {
            stats.ads_in_ms.unwrap_or(250)
        } else {
            stats.ads_out_ms.unwrap_or(250)
        }
        .max(20) as f32;
        let ads_rate = 1000.0 / ads_ms;
        if self.ads_blend < self.ads_target {
            self.ads_blend = (self.ads_blend + ads_rate * dt).min(self.ads_target);
        } else {
            self.ads_blend = (self.ads_blend - ads_rate * dt).max(self.ads_target);
        }

        if self.reload_timer > 0.0 {
            self.reload_timer = (self.reload_timer - dt).max(0.0);
            if self.reload_timer == 0.0 {
                self.ammo = self.clip_size;
            }
        } else if self.burst_left > 0 && self.fire_cooldown <= 0.0 {
            if self.fire_once(stats) {
                self.burst_left -= 1;
            } else {
                self.burst_left = 0;
            }
        }

        // Critically damped gun kick spring recovery.
        let decay = if self.ads_blend > 0.5 {
            stats.ads_gun_kick_speed_decay.unwrap_or(22.0)
        } else {
            stats.hip_gun_kick_speed_decay.unwrap_or(18.0)
        }
        .clamp(4.0, 80.0);
        let static_k = if self.ads_blend > 0.5 {
            stats.ads_gun_kick_static_decay.unwrap_or(120.0)
        } else {
            stats.hip_gun_kick_static_decay.unwrap_or(95.0)
        }
        .clamp(10.0, 400.0);
        for i in 0..3 {
            if let (Some(k), Some(v)) = (self.gun_kick.get_mut(i), self.gun_vel.get_mut(i)) {
                let accel = -(*k) * static_k - (*v) * decay;
                *v += accel * dt;
                *k += *v * dt;
                *k = k.clamp(-12.0, 12.0);
            }
        }

        // View kick recovery using real center speed (deg/s).
        let center_speed = if self.ads_blend > 0.5 {
            stats.ads_view_kick_center_speed
        } else {
            stats.hip_view_kick_center_speed
        }
        .unwrap_or(150.0)
        .max(20.0);
        for v in &mut self.view_kick {
            let step = center_speed * 0.08 * dt;
            if v.abs() <= step {
                *v = 0.0;
            } else {
                *v -= v.signum() * step;
            }
        }
        let hs_decay = (-16.0 * dt).exp();
        for h in &mut self.head_shake {
            *h *= hs_decay;
        }
    }

    /// Current effective FOV (degrees), interpolating from `hip_fov` to `fAdsZoomFov`.
    #[must_use]
    pub fn current_fov(&self, hip_fov: f32, stats: &WeaponStats) -> f32 {
        let ads_fov = stats.ads_zoom_fov.filter(|&f| (10.0..=110.0).contains(&f)).unwrap_or(55.0);
        let t = self.ads_blend * self.ads_blend * (3.0 - 2.0 * self.ads_blend);
        hip_fov + (ads_fov - hip_fov) * t
    }

    /// Reload progress `0.0..=1.0`, or `None` when not reloading.
    #[must_use]
    pub fn reload_progress(&self) -> Option<f32> {
        (self.reload_timer > 0.0 && self.reload_duration > 0.0)
            .then_some(1.0 - (self.reload_timer / self.reload_duration).clamp(0.0, 1.0))
    }
}

/// Procedural zero-retail-asset 3D background presets for the Weapon Viewmodel Simulator.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WeaponBackdrop {
    #[default]
    SkyboxRange,
    RangeGridRoom,
    StudioCyclorama,
    ClearDark,
}

impl WeaponBackdrop {
    pub const ALL: [(Self, &'static str); 4] = [
        (Self::SkyboxRange, "Skybox range"),
        (Self::RangeGridRoom, "Indoor range"),
        (Self::StudioCyclorama, "Studio cyclorama"),
        (Self::ClearDark, "Minimal dark"),
    ];

    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::SkyboxRange => "skybox",
            Self::RangeGridRoom => "range",
            Self::StudioCyclorama => "studio",
            Self::ClearDark => "dark",
        }
    }

    #[must_use]
    pub fn from_code(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "skybox" | "sky" | "outdoor" => Ok(Self::SkyboxRange),
            "range" | "grid" | "firing" => Ok(Self::RangeGridRoom),
            "studio" | "cyclorama" => Ok(Self::StudioCyclorama),
            "dark" | "clear" | "none" => Ok(Self::ClearDark),
            other => bail!("unknown weapon backdrop '{other}' (expected skybox, range, studio, or dark)"),
        }
    }
}

fn push_quad(verts: &mut Vec<Vertex>, idxs: &mut Vec<u32>, a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3], n: [f32; 3], color: [u8; 4]) {
    let base = verts.len() as u32;
    let mk = |pos: [f32; 3], uv: [f32; 2]| Vertex {
        pos,
        normal: n,
        tangent: [1.0, 0.0, 0.0],
        binormal_sign: 1.0,
        uv,
        color,
    };
    verts.push(mk(a, [0.0, 0.0]));
    verts.push(mk(b, [1.0, 0.0]));
    verts.push(mk(c, [1.0, 1.0]));
    verts.push(mk(d, [0.0, 1.0]));
    // Choose winding so face normal agrees with `n` under `viewer.rs` (CW front face).
    let (va, vb, vc, vn) = (glam::Vec3::from(a), glam::Vec3::from(b), glam::Vec3::from(c), glam::Vec3::from(n));
    let tri_n = (vc - va).cross(vb - va);
    if tri_n.dot(vn) >= 0.0 {
        idxs.extend_from_slice(&[base, base + 2, base + 1, base, base + 3, base + 2]);
    } else {
        idxs.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

/// Generates lightweight, zero-retail-asset 3D background geometry in CoD coordinates (+X forward, +Z up).
#[must_use]
pub fn generate_weapon_backdrop(kind: WeaponBackdrop) -> Option<(Model, Vec<SurfaceTextures>)> {
    let (mut verts, mut idxs) = (Vec::new(), Vec::new());
    match kind {
        WeaponBackdrop::ClearDark => return None,
        WeaponBackdrop::SkyboxRange => {
            // Open-air sunlit firing range pad rendered against the skybox (no ceiling or enclosing walls).
            // Floor at z = -60u matches authentic CoD standing eye height (60u).
            let floor_z = -60.0f32;
            let half_w = 280.0f32;
            let x_min = -280.0f32;
            let x_max = 600.0f32;
            let nx = 22usize;
            let ny = 14usize;
            let dx = (x_max - x_min) / nx as f32;
            let dy = (2.0 * half_w) / ny as f32;
            for ix in 0..nx {
                for iy in 0..ny {
                    let x0 = x_min + dx * ix as f32;
                    let x1 = x0 + dx;
                    let y0 = -half_w + dy * iy as f32;
                    let y1 = y0 + dy;
                    let alt = (ix + iy) % 2 == 0;
                    let lane = iy == 1 || iy == ny - 2;
                    let col = if lane && alt {
                        [168, 152, 108, 255]
                    } else if alt {
                        [126, 130, 134, 255]
                    } else {
                        [102, 106, 112, 255]
                    };
                    push_quad(&mut verts, &mut idxs, [x0, y0, floor_z], [x0, y1, floor_z], [x1, y1, floor_z], [x1, y0, floor_z], [0.0, 0.0, 1.0], col);
                }
            }
            // Low perimeter waist-high range curbs (open sky above).
            let curb_z = floor_z + 28.0;
            let curb_col = [118, 122, 128, 255];
            push_quad(&mut verts, &mut idxs, [x_min, -half_w, floor_z], [x_max, -half_w, floor_z], [x_max, -half_w, curb_z], [x_min, -half_w, curb_z], [0.0, 1.0, 0.0], curb_col);
            push_quad(&mut verts, &mut idxs, [x_min, half_w, floor_z], [x_min, half_w, curb_z], [x_max, half_w, curb_z], [x_max, half_w, floor_z], [0.0, -1.0, 0.0], curb_col);
            push_quad(&mut verts, &mut idxs, [x_max, -half_w, floor_z], [x_max, half_w, floor_z], [x_max, half_w, curb_z + 18.0], [x_max, -half_w, curb_z + 18.0], [-1.0, 0.0, 0.0], [110, 114, 120, 255]);
            // Three downrange silhouette targets.
            for (tx, ty, col) in [
                (180.0f32, -44.0f32, [224, 146, 64, 255]),
                (290.0f32, 8.0f32, [228, 86, 78, 255]),
                (420.0f32, 62.0f32, [86, 178, 232, 255]),
            ] {
                push_quad(&mut verts, &mut idxs, [tx, ty - 2.2, floor_z], [tx, ty + 2.2, floor_z], [tx, ty + 2.2, -16.0], [tx, ty - 2.2, -16.0], [-1.0, 0.0, 0.0], [52, 56, 64, 255]);
                push_quad(&mut verts, &mut idxs, [tx, ty - 14.0, -16.0], [tx, ty + 14.0, -16.0], [tx, ty + 14.0, 28.0], [tx, ty - 14.0, 28.0], [-1.0, 0.0, 0.0], col);
                push_quad(&mut verts, &mut idxs, [tx - 0.5, ty - 6.0, -2.0], [tx - 0.5, ty + 6.0, -2.0], [tx - 0.5, ty + 6.0, 14.0], [tx - 0.5, ty - 6.0, 14.0], [-1.0, 0.0, 0.0], [244, 246, 250, 255]);
                push_quad(&mut verts, &mut idxs, [tx - 0.9, ty - 2.2, 3.0], [tx - 0.9, ty + 2.2, 3.0], [tx - 0.9, ty + 2.2, 9.0], [tx - 0.9, ty - 2.2, 9.0], [-1.0, 0.0, 0.0], [34, 38, 44, 255]);
            }
        }
        WeaponBackdrop::StudioCyclorama => {
            // Curved studio sweep behind and beneath the weapon viewmodel.
            let half_w = 180.0f32;
            let floor_z = -48.0f32;
            let steps = 16usize;
            for i in 0..steps {
                let t0 = i as f32 / steps as f32;
                let t1 = (i + 1) as f32 / steps as f32;
                let pt = |t: f32| {
                    if t < 0.5 {
                        let u = t * 2.0;
                        (-30.0 + u * 210.0, floor_z, [0.0, 0.0, 1.0], (82.0 + u * 18.0) as u8)
                    } else {
                        let a = (t - 0.5) * std::f32::consts::PI;
                        let r = 90.0;
                        (180.0 + a.sin() * r, floor_z + (1.0 - a.cos()) * r, [-a.sin(), 0.0, a.cos()], (100.0 + (t - 0.5) * 44.0) as u8)
                    }
                };
                let (x0, z0, n0, l0) = pt(t0);
                let (x1, z1, _n1, _l1) = pt(t1);
                let col = [l0, l0.saturating_add(4), l0.saturating_add(12), 255];
                push_quad(&mut verts, &mut idxs, [x0, -half_w, z0], [x0, half_w, z0], [x1, half_w, z1], [x1, -half_w, z1], n0, col);
            }
        }
        WeaponBackdrop::RangeGridRoom => {
            // Firing range bay (+X forward): checkered floor, side walls, ceiling ribs, distance markers, and 3 silhouette targets.
            let floor_z = -56.0f32;
            let ceil_z = 92.0f32;
            let half_w = 180.0f32;
            let depth = 640.0f32;
            let nx = 16usize;
            let ny = 8usize;
            for ix in 0..nx {
                for iy in 0..ny {
                    let x0 = -40.0 + (depth / nx as f32) * ix as f32;
                    let x1 = -40.0 + (depth / nx as f32) * (ix + 1) as f32;
                    let y0 = -half_w + (2.0 * half_w / ny as f32) * iy as f32;
                    let y1 = -half_w + (2.0 * half_w / ny as f32) * (iy + 1) as f32;
                    let lane_edge = iy == 0 || iy == ny - 1;
                    let alt = (ix + iy) % 2 == 0;
                    let col = if lane_edge && alt {
                        [138, 122, 82, 255]
                    } else if alt {
                        [116, 122, 134, 255]
                    } else {
                        [82, 87, 96, 255]
                    };
                    push_quad(&mut verts, &mut idxs, [x0, y0, floor_z], [x0, y1, floor_z], [x1, y1, floor_z], [x1, y0, floor_z], [0.0, 0.0, 1.0], col);
                }
            }
            // Side walls, back wall & ceiling with clear contrast.
            push_quad(&mut verts, &mut idxs, [-40.0, -half_w, floor_z], [depth - 40.0, -half_w, floor_z], [depth - 40.0, -half_w, ceil_z], [-40.0, -half_w, ceil_z], [0.0, 1.0, 0.0], [116, 122, 132, 255]);
            push_quad(&mut verts, &mut idxs, [depth - 40.0, half_w, floor_z], [-40.0, half_w, floor_z], [-40.0, half_w, ceil_z], [depth - 40.0, half_w, ceil_z], [0.0, -1.0, 0.0], [104, 110, 120, 255]);
            push_quad(&mut verts, &mut idxs, [depth - 40.0, -half_w, floor_z], [depth - 40.0, half_w, floor_z], [depth - 40.0, half_w, ceil_z], [depth - 40.0, -half_w, ceil_z], [-1.0, 0.0, 0.0], [70, 76, 86, 255]);
            push_quad(&mut verts, &mut idxs, [-40.0, half_w, ceil_z], [-40.0, -half_w, ceil_z], [depth - 40.0, -half_w, ceil_z], [depth - 40.0, half_w, ceil_z], [0.0, 0.0, -1.0], [62, 68, 78, 255]);

            // Overhead lighting ribs at regular distance intervals (10m/20m/30m/40m feel).
            for rib_x in [120.0f32, 260.0, 400.0, 540.0] {
                push_quad(&mut verts, &mut idxs, [rib_x - 6.0, -half_w + 16.0, ceil_z - 0.8], [rib_x + 6.0, -half_w + 16.0, ceil_z - 0.8], [rib_x + 6.0, half_w - 16.0, ceil_z - 0.8], [rib_x - 6.0, half_w - 16.0, ceil_z - 0.8], [0.0, 0.0, -1.0], [220, 228, 240, 255]);
                // Wall stripe aligned to each rib.
                push_quad(&mut verts, &mut idxs, [rib_x - 2.0, -half_w + 0.8, floor_z], [rib_x + 2.0, -half_w + 0.8, floor_z], [rib_x + 2.0, -half_w + 0.8, ceil_z], [rib_x - 2.0, -half_w + 0.8, ceil_z], [0.0, 1.0, 0.0], [186, 152, 92, 255]);
                push_quad(&mut verts, &mut idxs, [rib_x - 2.0, half_w - 0.8, floor_z], [rib_x + 2.0, half_w - 0.8, floor_z], [rib_x + 2.0, half_w - 0.8, ceil_z], [rib_x - 2.0, half_w - 0.8, ceil_z], [0.0, -1.0, 0.0], [186, 152, 92, 255]);
            }

            // Three calibrated range silhouette targets with stand posts & crisp bullseyes.
            for (x, y, z, hw, hh, col) in [
                (180.0f32, -62.0f32, -6.0f32, 16.0f32, 26.0f32, [224, 152, 68, 255]),
                (340.0, 0.0, 2.0, 18.0, 28.0, [228, 86, 78, 255]),
                (520.0, 68.0, 6.0, 20.0, 30.0, [92, 188, 232, 255]),
            ] {
                // Support stand from floor to target bottom.
                push_quad(&mut verts, &mut idxs, [x + 1.0, y - 3.0, floor_z], [x + 1.0, y + 3.0, floor_z], [x + 1.0, y + 3.0, z - hh], [x + 1.0, y - 3.0, z - hh], [-1.0, 0.0, 0.0], [48, 52, 58, 255]);
                // Target board.
                push_quad(&mut verts, &mut idxs, [x, y - hw, z - hh], [x, y + hw, z - hh], [x, y + hw, z + hh], [x, y - hw, z + hh], [-1.0, 0.0, 0.0], col);
                // White center card + inner red/dark bullseye.
                push_quad(&mut verts, &mut idxs, [x - 0.6, y - 7.0, z - 7.0], [x - 0.6, y + 7.0, z - 7.0], [x - 0.6, y + 7.0, z + 7.0], [x - 0.6, y - 7.0, z + 7.0], [-1.0, 0.0, 0.0], [244, 244, 242, 255]);
                push_quad(&mut verts, &mut idxs, [x - 1.1, y - 2.6, z - 2.6], [x - 1.1, y + 2.6, z - 2.6], [x - 1.1, y + 2.6, z + 2.6], [x - 1.1, y - 2.6, z + 2.6], [-1.0, 0.0, 0.0], [36, 38, 44, 255]);
            }
        }
    }
    let surf = Surface {
        vertices: verts,
        indices: idxs,
        rigid: Vec::new(),
        blend_counts: [0; 4],
        blend: Vec::new(),
        header: [0; 84],
    };
    Some((
        Model {
            name: format!("__weapon_backdrop_{}", kind.code()),
            surfaces: vec![surf],
        },
        vec![SurfaceTextures::default()],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_v461_weapon_record_fields_with_confidence() {
        let mut rec = vec![0u8; WeaponLayout::SIZE_319];
        rec[3696..3700].copy_from_slice(&85i32.to_le_bytes()); // iFireTime
        rec[2140..2144].copy_from_slice(&2150i32.to_le_bytes()); // iReloadTime
        rec[3688..3692].copy_from_slice(&30i32.to_le_bytes()); // iClipSize
        rec[3100..3104].copy_from_slice(&45.0f32.to_le_bytes()); // fAdsZoomFov
        rec[3308..3312].copy_from_slice(&0.4f32.to_le_bytes()); // horizViewJitter

        let stats = WeaponStats::decode(&rec);
        assert_eq!(stats.layout, Some(WeaponLayout::Codol319));
        assert_eq!(stats.fire_time_ms, Some(85));
        assert_eq!(stats.reload_time_ms, Some(2150));
        assert_eq!(stats.clip_size, Some(30));
        assert_eq!(stats.ads_zoom_fov, Some(45.0));
        assert_eq!(stats.horiz_view_jitter, Some(0.4));
        assert!(stats.rpm().is_some_and(|r| (r - 705.88).abs() < 1.0));
        let fire_attr = stats.attrs.iter().find(|a| a.name == "iFireTime").unwrap();
        assert_eq!(fire_attr.confidence, FieldConfidence::Verified);
        assert_eq!(fire_attr.unit, "ms");
    }

    #[test]
    fn rig_overrides_round_trip_json() {
        let mut o = WeaponRigOverrides {
            weapon: "ak47_mp".into(),
            viewhands_override: Some("viewhands_opfor".into()),
            viewmodel_offset: [1.5, -0.5, 0.25],
            hip_fov: 72.0,
            ..Default::default()
        };
        o.anim_overrides.insert("WEAP_ANIM_RELOAD".into(), "viewmodel_m4_reload".into());
        o.hidden_tags.insert("tag_red_dot".into());
        let json = o.to_json_pretty();
        let back = WeaponRigOverrides::from_json_str(&json).unwrap();
        assert_eq!(back, o);
    }

    #[test]
    fn sim_fires_recoils_ads_and_reloads() {
        let stats = WeaponStats {
            clip_size: Some(3),
            fire_time_ms: Some(100),
            reload_time_ms: Some(500),
            ads_in_ms: Some(200),
            ads_zoom_fov: Some(40.0),
            horiz_view_jitter: Some(0.5),
            ..Default::default()
        };
        let mut sim = WeaponSim::default();
        sim.sync_clip(&stats);
        sim.ads_target = 1.0;
        assert!(sim.fire_once(&stats));
        assert_eq!(sim.ammo, 2);
        assert!(sim.view_kick[0] > 0.0);
        for _ in 0..10 {
            sim.step(0.025, &stats);
        }
        assert!(sim.ads_blend > 0.9);
        assert!(sim.current_fov(65.0, &stats) < 42.0);
        sim.start_reload(&stats);
        assert!(sim.reload_progress().is_some());
        for _ in 0..25 {
            sim.step(0.025, &stats);
        }
        assert_eq!(sim.ammo, 3);
    }

    #[test]
    fn backdrop_generator_produces_valid_geometry() {
        assert!(generate_weapon_backdrop(WeaponBackdrop::ClearDark).is_none());
        let (range, tex) = generate_weapon_backdrop(WeaponBackdrop::RangeGridRoom).unwrap();
        assert_eq!(range.surfaces.len(), tex.len());
        assert!(range.surfaces[0].vertices.len() > 100);
        assert_eq!(range.surfaces[0].indices.len() % 3, 0);
        let (studio, _) = generate_weapon_backdrop(WeaponBackdrop::StudioCyclorama).unwrap();
        assert!(studio.surfaces[0].vertices.len() > 20);
    }

    #[test]
    fn part_role_classification_identifies_weapon_mechanics() {
        assert_eq!(WeaponPartRole::classify("j_bolt"), WeaponPartRole::Bolt);
        assert_eq!(WeaponPartRole::classify("tag_clip"), WeaponPartRole::Magazine);
        assert_eq!(WeaponPartRole::classify("tag_flash"), WeaponPartRole::Muzzle);
        assert_eq!(WeaponPartRole::classify("tag_brass"), WeaponPartRole::ShellEject);
        assert_eq!(WeaponPartRole::classify("tag_weapon_right"), WeaponPartRole::Mount);
    }

    #[test]
    fn compact_attrs_round_trip_preserves_values_without_raw_blob() {
        let mut rec = vec![0u8; WeaponLayout::SIZE_319];
        let spec = field_specs().iter().find(|s| s.name == "iFireTime").unwrap();
        let off = spec.v319_off.unwrap();
        rec[off..off + 4].copy_from_slice(&80i32.to_le_bytes());
        let fov_spec = field_specs().iter().find(|s| s.name == "fAdsZoomFov").unwrap();
        let foff = fov_spec.v319_off.unwrap();
        rec[foff..foff + 4].copy_from_slice(&45.0f32.to_le_bytes());
        let orig = WeaponStats::decode(&rec);
        let (tag, compact) = orig.to_compact_attrs();
        assert_eq!(tag, Some(WeaponLayout::Codol319.tag()));
        assert!(!compact.is_empty());
        assert!(compact.len() < 10);
        let back = WeaponStats::from_compact_attrs(tag, &compact);
        assert_eq!(back.fire_time_ms, Some(80));
        assert_eq!(back.ads_zoom_fov, Some(45.0));
        assert_eq!(back.attrs.len(), orig.attrs.len());
    }
}
