//! Effect definitions read from a zone, and a library of them by name with the materials they use.

use crate::modelindex::{MaterialState, SurfaceTextures};
use crate::zone::replay::{FxElemRec, FxRec, FxVisualRec, Recorder, Replay};
use crate::zone::{Zone, fastfile};
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

/// Element flags in the IW4 numbering (CoDOL zones store bits 8 to 15 one bit higher; [`Elem::flags`] is converted).
pub mod flags {
    pub const SPAWN_RELATIVE_TO_EFFECT: u32 = 0x2;
    pub const SPAWN_OFFSET_SPHERE: u32 = 0x10;
    pub const SPAWN_OFFSET_CYLINDER: u32 = 0x20;
    pub const SPAWN_OFFSET_MASK: u32 = 0x30;
    pub const RUN_RELATIVE_TO_SPAWN: u32 = 0x40;
    pub const RUN_RELATIVE_TO_EFFECT: u32 = 0x80;
    pub const RUN_RELATIVE_TO_OFFSET: u32 = 0xC0;
    pub const RUN_MASK: u32 = 0xC0;
    pub const USE_COLLISION: u32 = 0x100;
    pub const DIE_ON_TOUCH: u32 = 0x200;
    pub const HAS_VELOCITY_GRAPH_LOCAL: u32 = 0x100_0000;
    pub const HAS_VELOCITY_GRAPH_WORLD: u32 = 0x200_0000;
    pub const HAS_GRAVITY: u32 = 0x400_0000;
    pub const USE_MODEL_PHYSICS: u32 = 0x800_0000;
    pub const NONUNIFORM_SCALE: u32 = 0x1000_0000;
    pub const DISABLED: u32 = 0x8000_0000;
}

/// Element types in the CoDOL numbering.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ElemType {
    Billboard,
    Oriented,
    Rotated,
    Tail,
    Line,
    Trail,
    Cloud,
    SparkCloud,
    SparkFountain,
    Model,
    OmniLight,
    SpotLight,
    Sound,
    Decal,
    Runner,
    Unknown(u8),
}

impl ElemType {
    pub fn from_codol(t: u8) -> ElemType {
        use ElemType::*;
        match t {
            0 => Billboard,
            1 => Oriented,
            2 => Rotated,
            3 => Tail,
            4 => Line,
            5 => Trail,
            6 => Cloud,
            7 => SparkCloud,
            8 => SparkFountain,
            9 => Model,
            10 => OmniLight,
            11 => SpotLight,
            12 => Sound,
            13 => Decal,
            14 => Runner,
            n => Unknown(n),
        }
    }

    pub fn from_schema(game: crate::zone::schema_walk::Game, t: u8) -> ElemType {
        use crate::zone::schema_walk::Game;
        use ElemType::*;
        match (game, t) {
            (Game::Iw3 | Game::T4 | Game::Iw4 | Game::Iw5 | Game::T5 | Game::T6, 0) => Billboard,
            (Game::Iw3 | Game::T4 | Game::Iw4 | Game::Iw5 | Game::T5 | Game::T6, 1) => Oriented,
            (Game::T5 | Game::T6, 2) => Rotated,
            (Game::Iw3 | Game::T4 | Game::Iw4 | Game::Iw5, 2) | (Game::T5 | Game::T6, 3) => Tail,
            (Game::T4, 3) | (Game::T5 | Game::T6, 4) => Line,
            (Game::Iw3 | Game::Iw4 | Game::Iw5, 3) | (Game::T4, 4) | (Game::T5 | Game::T6, 5) => Trail,
            (Game::Iw3 | Game::Iw4 | Game::Iw5, 4) | (Game::T4, 5) | (Game::T5 | Game::T6, 6) => Cloud,
            (Game::Iw4 | Game::Iw5, 5) => SparkCloud,
            (Game::Iw4 | Game::Iw5, 6) => SparkFountain,
            (Game::Iw3, 5) | (Game::T4, 6) | (Game::Iw4 | Game::Iw5 | Game::T5 | Game::T6, 7) => Model,
            (Game::Iw3, 6) | (Game::T4, 7) | (Game::Iw4 | Game::Iw5 | Game::T5 | Game::T6, 8) => OmniLight,
            (Game::Iw3, 7) | (Game::T4, 8) | (Game::Iw4 | Game::Iw5 | Game::T5 | Game::T6, 9) => SpotLight,
            (Game::Iw3, 8) | (Game::T4, 9) | (Game::Iw4 | Game::Iw5 | Game::T5 | Game::T6, 10) => Sound,
            (Game::Iw3, 9) | (Game::T4, 10) | (Game::Iw4 | Game::Iw5 | Game::T5 | Game::T6, 11) => Decal,
            (Game::Iw3, 10) | (Game::T4, 11) | (Game::Iw4 | Game::Iw5 | Game::T5 | Game::T6, 12) => Runner,
            (_, n) => Unknown(n),
        }
    }

    pub fn from_iw6(t: u8) -> ElemType {
        use ElemType::*;
        match t {
            0 => Billboard,
            1 => Oriented,
            2 => Tail,
            3 => Trail,
            4 | 5 => Cloud,
            6 => SparkCloud,
            7 => SparkFountain,
            11 => Model,
            12 => OmniLight,
            13 => SpotLight,
            14 => Sound,
            15 => Decal,
            16 | 17 => Runner,
            n => Unknown(n),
        }
    }

    pub fn from_iw7(t: u8) -> ElemType {
        use ElemType::*;
        match t {
            0 | 4 | 5 => Billboard,
            1 => Oriented,
            2 => Tail,
            3 => Trail,
            6 => Cloud,
            7 => SparkCloud,
            8 => SparkFountain,
            9 => Model,
            10 => OmniLight,
            11 => SpotLight,
            12 => Sound,
            13 => Decal,
            14 => Runner,
            n => Unknown(n),
        }
    }

    pub fn name(self) -> &'static str {
        use ElemType::*;
        match self {
            Billboard => "billboard sprite",
            Oriented => "oriented sprite",
            Rotated => "rotated sprite",
            Tail => "tail",
            Line => "line",
            Trail => "trail",
            Cloud => "cloud",
            SparkCloud => "spark cloud",
            SparkFountain => "spark fountain",
            Model => "model",
            OmniLight => "omni light",
            SpotLight => "spot light",
            Sound => "sound",
            Decal => "decal",
            Runner => "runner",
            Unknown(_) => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Range {
    pub base: f32,
    pub amp: f32,
}

impl Range {
    pub fn at(self, r: f32) -> f32 {
        self.base + self.amp * r
    }
}

/// `FxElemVec3Range`: a base vector and a random amplitude.
#[derive(Clone, Copy, Debug, Default)]
pub struct Vec3Range {
    pub base: [f32; 3],
    pub amp: [f32; 3],
}

/// `FxElemVelStateSample`: velocity and its integral, in the element's frame (`local`) and the world's.
#[derive(Clone, Copy, Debug, Default)]
pub struct VelSample {
    pub local_velocity: Vec3Range,
    pub local_delta: Vec3Range,
    pub world_velocity: Vec3Range,
    pub world_delta: Vec3Range,
}

/// `FxElemVisualState`.
#[derive(Clone, Copy, Debug, Default)]
pub struct VisState {
    pub color: [u8; 4],
    pub rotation_delta: f32,
    pub rotation_total: f32,
    pub size: [f32; 2],
    pub scale: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct VisSample {
    pub base: VisState,
    pub amp: VisState,
}

/// `FxElemAtlas`: how a sprite steps through the cells of its texture.
#[derive(Clone, Copy, Debug, Default)]
pub struct Atlas {
    pub behavior: u8,
    pub index: u8,
    pub fps: u8,
    pub loop_count: u8,
    pub col_bits: u8,
    pub row_bits: u8,
    pub entry_count: i16,
}

/// `FxTrailDef`: the cross-section of a trail ribbon and how it is cut.
#[derive(Clone, Debug, Default)]
pub struct Trail {
    pub scroll_time_msec: i32,
    pub repeat_dist: i32,
    pub inv_split_dist: f32,
    pub inv_split_arc_dist: f32,
    pub inv_split_time: f32,
    /// (x, y, u) of each cross-section vertex.
    pub verts: Vec<[f32; 3]>,
    pub indices: Vec<u16>,
}

/// `FxSparkFountainDef`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Fountain {
    pub gravity: f32,
    pub bounce_frac: f32,
    pub bounce_rand: f32,
    pub spark_spacing: f32,
    pub spark_length: f32,
    pub spark_count: i32,
    pub loop_time: f32,
    pub vel_min: f32,
    pub vel_max: f32,
    pub vel_cone_frac: f32,
    pub rest_speed: f32,
    pub boost_time: f32,
    pub boost_factor: f32,
}

/// What an element draws.
#[derive(Clone, Debug)]
pub enum Visual {
    Material { name: String, textures: SurfaceTextures, state: Option<MaterialState> },
    Model(String),
    /// A sound alias, or the effect a runner starts.
    Name(String),
    None,
}

impl Visual {
    pub fn label(&self) -> &str {
        match self {
            Visual::Material { name, .. } | Visual::Model(name) | Visual::Name(name) => name,
            Visual::None => "-",
        }
    }
}

/// `FxElemDef`.
#[derive(Clone, Debug)]
pub struct Elem {
    /// IW4 numbering, see [`flags`].
    pub flags: u32,
    pub elem_type: ElemType,
    /// Looping: (interval msec, count); one-shot: (count base, count amplitude).
    pub spawn: [i32; 2],
    pub spawn_range: Range,
    pub fade_in: Range,
    pub fade_out: Range,
    pub cull_radius: f32,
    pub delay_msec: [i32; 2],
    pub life_msec: [i32; 2],
    pub origin: [Range; 3],
    pub offset_radius: Range,
    pub offset_height: Range,
    pub angles: [Range; 3],
    pub angular_velocity: [Range; 3],
    pub initial_rotation: Range,
    pub gravity: Range,
    pub reflection: Range,
    pub atlas: Atlas,
    pub vel: Vec<VelSample>,
    pub vis: Vec<VisSample>,
    pub visuals: Vec<Visual>,
    pub coll_bounds: [f32; 6],
    pub on_impact: Option<String>,
    pub on_death: Option<String>,
    pub emitted: Option<String>,
    pub emit_dist: Range,
    pub emit_dist_variance: Range,
    pub trail: Option<Trail>,
    pub fountain: Option<Fountain>,
    pub sort_order: u8,
    pub lighting_frac: u8,
}

impl Elem {
    pub fn has(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }
}

/// `FxEffectDef`: the elements in three runs, looping, one-shot, then emission.
#[derive(Clone, Debug)]
pub struct Effect {
    pub name: String,
    pub flags: u32,
    pub total_size: i32,
    pub looping_life_msec: i32,
    pub looping: usize,
    pub one_shot: usize,
    pub emission: usize,
    pub elems: Vec<Elem>,
    /// The zone it was read from.
    pub zone: String,
}

impl Effect {
    pub fn looping_elems(&self) -> &[Elem] {
        &self.elems[..self.looping.min(self.elems.len())]
    }
    pub fn one_shot_elems(&self) -> &[Elem] {
        let a = self.looping.min(self.elems.len());
        &self.elems[a..(a + self.one_shot).min(self.elems.len())]
    }
    pub fn emission_elems(&self) -> &[Elem] {
        let a = (self.looping + self.one_shot).min(self.elems.len());
        &self.elems[a..]
    }
    /// A rough radius the effect reaches: spawn offsets plus the distance its fastest elements travel plus their size.
    pub fn reach(&self) -> f32 {
        let mut r = 0.0f32;
        for e in &self.elems {
            let origin = e.origin.iter().map(|o| o.base.abs() + o.amp.abs()).fold(0.0, f32::max);
            let offset = e.offset_radius.base.abs() + e.offset_radius.amp.abs();
            let life = (e.life_msec[0] + e.life_msec[1].max(0)) as f32;
            let speed = e.vel.iter().map(|v| {
                let m = |r: &Vec3Range| (0..3).map(|i| (r.base[i].abs() + r.amp[i].abs()).powi(2)).sum::<f32>().sqrt();
                m(&v.local_velocity) + m(&v.world_velocity)
            }).fold(0.0, f32::max);
            let size = e.vis.iter().map(|v| v.base.size[0].abs() + v.amp.size[0].abs()).fold(0.0, f32::max);
            let travel = (speed * life * 0.25).min(500.0);
            r = r.max(origin + offset + travel + size);
        }
        r.clamp(16.0, 2000.0)
    }

    /// Every effect name this one can start (emitted, on impact, on death, runners).
    pub fn references(&self) -> Vec<String> {
        let mut out = Vec::new();
        for e in &self.elems {
            out.extend([&e.on_impact, &e.on_death, &e.emitted].into_iter().flatten().cloned());
            if e.elem_type == ElemType::Runner {
                out.extend(e.visuals.iter().filter_map(|v| if let Visual::Name(n) = v { Some(n.clone()) } else { None }));
            }
        }
        out.sort();
        out.dedup();
        out
    }
}

fn f32_at(d: &[u8], o: usize) -> f32 {
    f32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}
fn i32_at(d: &[u8], o: usize) -> i32 {
    i32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}
fn range(d: &[u8], o: usize) -> Range {
    Range { base: f32_at(d, o), amp: f32_at(d, o + 4) }
}
fn vec3_range(d: &[u8], o: usize) -> Vec3Range {
    Vec3Range { base: std::array::from_fn(|i| f32_at(d, o + 4 * i)), amp: std::array::from_fn(|i| f32_at(d, o + 12 + 4 * i)) }
}
fn vis_state(d: &[u8], o: usize) -> VisState {
    VisState {
        color: [d[o], d[o + 1], d[o + 2], d[o + 3]],
        rotation_delta: f32_at(d, o + 4),
        rotation_total: f32_at(d, o + 8),
        size: [f32_at(d, o + 12), f32_at(d, o + 16)],
        scale: f32_at(d, o + 20),
    }
}

/// CoDOL element flags to the IW4 numbering: CoDOL inserted a flag at 0x100, so its bits 9 to 16 are IW4's 8 to 15.
pub fn iw4_flags(codol: u32) -> u32 {
    (codol & 0xFFFF_00FF) | ((codol >> 1) & 0xFF00)
}

/// A model an effect element places, with the images and blend state of each surface.
pub struct LoadedModel {
    pub model: crate::model::Model,
    pub textures: Vec<SurfaceTextures>,
    pub states: Vec<Option<MaterialState>>,
}

/// The models named in `wanted` whose first LOD's geometry the zone itself holds (effect debris usually does; world models stream).
fn zone_models(zone: &Zone, rec: &Recorder, mats: &MaterialTable, wanted: &std::collections::HashSet<String>) -> HashMap<String, Arc<LoadedModel>> {
    let d = &zone.data;
    let mut out = HashMap::new();
    for m in &rec.models {
        let Some(name) = m.name.as_ref().map(|n| n.trim_start_matches(',').to_ascii_lowercase()) else { continue };
        if !wanted.contains(&name) || out.contains_key(&name) {
            continue;
        }
        let surfs = if m.lod_start[0] >= 0 { Some(m.lod_start[0] as usize) } else { rec.aliases.get(&(3, m.lod_ref[0])).copied() };
        let Some(meshes) = surfs.and_then(|s| rec.surf_meshes.get(&s)) else { continue };
        let mut surfaces = Vec::new();
        for sm in meshes {
            let (Some((v, nv)), Some((t, nt))) = (sm.vertices, sm.triangles) else { continue };
            if let Some(s) = crate::model::surface_from_zone(&d[sm.header..sm.header + 84], &d[v..v + 32 * nv], &d[t..t + 6 * nt]) {
                surfaces.push(s);
            }
        }
        if surfaces.is_empty() || surfaces.len() != meshes.len() {
            continue;
        }
        // the model's material slots, in surface order
        let material = |k: usize| -> (SurfaceTextures, Option<MaterialState>) {
            let start = m.mat_start.get(k).and_then(|&s| usize::try_from(s).ok()).or_else(|| m.mat_ref.get(k).and_then(|r| rec.aliases.get(&(5, *r))).copied());
            let name = start.and_then(|s| rec.material_by_start.get(&s)).and_then(|&i| rec.materials[i].name.clone());
            name.and_then(|n| mats.get(&n).or_else(|| mats.get(n.trim_start_matches(','))).cloned()).unwrap_or_default()
        };
        let (textures, states) = (0..surfaces.len()).map(material).unzip();
        out.insert(name.clone(), Arc::new(LoadedModel { model: crate::model::Model { name, surfaces }, textures, states }));
    }
    out
}

/// A material's colour / normal / specular images and its blend state, by material name.
pub type MaterialTable = HashMap<String, (SurfaceTextures, Option<MaterialState>)>;

pub fn material_table(rec: &Recorder) -> MaterialTable {
    let textures = crate::zone::world::material_textures(rec);
    let mut out = MaterialTable::new();
    for m in &rec.materials {
        let Some(name) = &m.name else { continue };
        let state = MaterialState::decode(&m.header, &m.state_bits);
        out.entry(name.clone()).or_insert_with(|| (textures.get(name).cloned().unwrap_or_default(), state));
    }
    out
}

fn elem_of(d: &[u8], r: &FxElemRec, vis_stride: usize, codol: bool, mats: &MaterialTable) -> Elem {
    let e = r.at;
    let raw_flags = u32::from_le_bytes(d[e..e + 4].try_into().unwrap());
    let vel_count = d[e + 178] as usize + 1;
    let vis_count = d[e + 179] as usize + 1;
    let vel = r.vel.map_or(Vec::new(), |at| {
        (0..vel_count)
            .map(|i| {
                let o = at + 96 * i;
                VelSample { local_velocity: vec3_range(d, o), local_delta: vec3_range(d, o + 24), world_velocity: vec3_range(d, o + 48), world_delta: vec3_range(d, o + 72) }
            })
            .collect()
    });
    let half = vis_stride / 2;
    let vis = r.vis.map_or(Vec::new(), |at| (0..vis_count).map(|i| VisSample { base: vis_state(d, at + vis_stride * i), amp: vis_state(d, at + vis_stride * i + half) }).collect());
    let visuals = r
        .visuals
        .iter()
        .map(|v| match v {
            FxVisualRec::Material(Some(name), _) => {
                let (textures, state) = mats.get(name).or_else(|| mats.get(name.trim_start_matches(','))).cloned().unwrap_or_default();
                Visual::Material { name: name.trim_start_matches(',').to_string(), textures, state }
            }
            FxVisualRec::Model(Some(name)) => Visual::Model(name.trim_start_matches(',').to_string()),
            FxVisualRec::Name(Some(name)) => Visual::Name(name.clone()),
            _ => Visual::None,
        })
        .collect();
    let trail = (r.elem_type == 5).then_some(r.extended).flatten().map(|x| Trail {
        scroll_time_msec: i32_at(d, x),
        repeat_dist: i32_at(d, x + 4),
        inv_split_dist: f32_at(d, x + 8),
        inv_split_arc_dist: f32_at(d, x + 12),
        inv_split_time: f32_at(d, x + 16),
        verts: r.trail_verts.map_or(Vec::new(), |(at, n)| (0..n).map(|i| [f32_at(d, at + 20 * i), f32_at(d, at + 20 * i + 4), f32_at(d, at + 20 * i + 16)]).collect()),
        indices: r.trail_inds.map_or(Vec::new(), |(at, n)| (0..n).map(|i| u16::from_le_bytes([d[at + 2 * i], d[at + 2 * i + 1]])).collect()),
    });
    let fountain = (r.elem_type == 8).then_some(r.extended).flatten().map(|x| Fountain {
        gravity: f32_at(d, x),
        bounce_frac: f32_at(d, x + 4),
        bounce_rand: f32_at(d, x + 8),
        spark_spacing: f32_at(d, x + 12),
        spark_length: f32_at(d, x + 16),
        spark_count: i32_at(d, x + 20),
        loop_time: f32_at(d, x + 24),
        vel_min: f32_at(d, x + 28),
        vel_max: f32_at(d, x + 32),
        vel_cone_frac: f32_at(d, x + 36),
        rest_speed: f32_at(d, x + 40),
        boost_time: f32_at(d, x + 44),
        boost_factor: f32_at(d, x + 48),
    });
    let r3 = |o: usize| [range(d, o), range(d, o + 8), range(d, o + 16)];
    Elem {
        flags: if codol { iw4_flags(raw_flags) } else { raw_flags },
        elem_type: ElemType::from_codol(r.elem_type),
        spawn: [i32_at(d, e + 4), i32_at(d, e + 8)],
        spawn_range: range(d, e + 12),
        fade_in: range(d, e + 20),
        fade_out: range(d, e + 28),
        cull_radius: f32_at(d, e + 36),
        delay_msec: [i32_at(d, e + 40), i32_at(d, e + 44)],
        life_msec: [i32_at(d, e + 48), i32_at(d, e + 52)],
        origin: r3(e + 56),
        offset_radius: range(d, e + 80),
        offset_height: range(d, e + 88),
        angles: r3(e + 96),
        angular_velocity: r3(e + 120),
        initial_rotation: range(d, e + 144),
        gravity: range(d, e + 152),
        reflection: range(d, e + 160),
        atlas: Atlas {
            behavior: d[e + 168],
            index: d[e + 169],
            fps: d[e + 170],
            loop_count: d[e + 171],
            col_bits: d[e + 172],
            row_bits: d[e + 173],
            entry_count: i16::from_le_bytes([d[e + 174], d[e + 175]]),
        },
        vel,
        vis,
        visuals,
        coll_bounds: std::array::from_fn(|i| f32_at(d, e + 192 + 4 * i)),
        on_impact: r.on_impact.clone(),
        on_death: r.on_death.clone(),
        emitted: r.emitted.clone(),
        emit_dist: range(d, e + 228),
        emit_dist_variance: range(d, e + 236),
        trail,
        fountain,
        sort_order: d[e + 248],
        lighting_frac: d[e + 249],
    }
}

pub fn effect_of(d: &[u8], r: &FxRec, codol: bool, mats: &MaterialTable, zone: &str) -> Option<Effect> {
    let name = r.name.clone()?.trim_start_matches(',').to_string();
    let h = r.header;
    Some(Effect {
        name,
        flags: i32_at(d, h + 4) as u32,
        total_size: i32_at(d, h + 8),
        looping_life_msec: i32_at(d, h + 12),
        looping: i32_at(d, h + 16).max(0) as usize,
        one_shot: i32_at(d, h + 20).max(0) as usize,
        emission: i32_at(d, h + 24).max(0) as usize,
        elems: r.elems.iter().map(|e| elem_of(d, e, r.vis_stride, codol, mats)).collect(),
        zone: zone.to_string(),
    })
}

/// Whether a fastfile's effects can be read by [`read_zone_any`] (CoDOL, CoD4, WaW, MW2, BO1, MW3, BO2, or Ghosts).
pub fn can_read_zone(p: &fastfile::Peek) -> bool {
    if p.big_endian {
        return false;
    }
    schema_game_of(p).is_some()
        || (p.family == fastfile::Family::Iw
            && matches!(
                p.version,
                fastfile::VERSION_C1
                    | fastfile::VERSION_QA
                    | fastfile::VERSION_319
                    | crate::zone::iw6::VERSION_IW6
                    | crate::zone::iw7::VERSION_IW7
            ))
}

fn schema_game_of(p: &fastfile::Peek) -> Option<crate::zone::schema_walk::Game> {
    use crate::zone::schema_walk::Game;
    if p.big_endian {
        return None;
    }
    match (p.family, p.version) {
        (fastfile::Family::Iw, 5) => Some(Game::Iw3),
        (fastfile::Family::Iw, fastfile::VERSION_T4) => Some(Game::T4),
        (fastfile::Family::Iw, 276) => Some(Game::Iw4),
        (fastfile::Family::Iw, fastfile::VERSION_T5) => Some(Game::T5),
        (fastfile::Family::Iw, 1) => Some(Game::Iw5),
        (fastfile::Family::Treyarch, fastfile::VERSION_BO2) => Some(Game::T6),
        _ => None,
    }
}

/// Reads effects, materials, and debris models from any supported zone (CoDOL, CoD4, WaW, MW2, BO1, MW3, BO2, or Ghosts).
pub fn read_zone_any(path: &Path, key: Option<&fastfile::ArchiveKey>) -> Result<(Vec<Effect>, MaterialTable, HashMap<String, Arc<LoadedModel>>)> {
    let peek = fastfile::peek(path)?;
    if !peek.big_endian && peek.family == fastfile::Family::Iw && peek.version == crate::zone::iw6::VERSION_IW6 {
        return read_iw6_zone_fx(path);
    }
    if !peek.big_endian && peek.family == fastfile::Family::Iw && peek.version == crate::zone::iw7::VERSION_IW7 {
        return read_iw7_zone_fx(path);
    }
    if let Some(game) = schema_game_of(&peek) {
        return read_schema_zone(game, path);
    }
    let key = key.context("CoDOL zones need an archive key")?;
    read_zone(path, key)
}

/// Reads effects, materials, and debris models from a Call of Duty: Ghosts (`iw6`, v565) fastfile.
pub fn read_iw6_zone_fx(path: &Path) -> Result<(Vec<Effect>, MaterialTable, HashMap<String, Arc<LoadedModel>>)> {
    use crate::zone::iw6;
    use crate::zone::iw6_assets::{read_iw6_material, read_iw6_xmodel, read_iw6_xmodelsurfs};
    use crate::zone::iw6_walk::{
        self, ASSET_FX, ASSET_IMAGE, ASSET_MATERIAL, ASSET_TECHNIQUE_SET, ASSET_XMODEL,
        ASSET_XMODELSURFS, Addr, View,
    };

    let zone = iw6::open(path)?;
    let zone_name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();

    let mut images: HashMap<u32, String> = HashMap::new();
    let mut techsets: HashMap<u32, String> = HashMap::new();
    let mut mats_by_id: HashMap<u32, (String, SurfaceTextures, Option<MaterialState>)> = HashMap::new();
    let mut export_mats: HashMap<u32, crate::export::ExportMaterial> = HashMap::new();
    let mut mats: MaterialTable = HashMap::new();
    let mut xmodelsurfs: HashMap<u32, Vec<crate::export::Part>> = HashMap::new();
    let mut model_names: HashMap<u32, String> = HashMap::new();
    let mut extracted_models: Vec<crate::zone::iw_assets::ExtractedModel> = Vec::new();
    let mut fx_names: HashMap<u32, String> = HashMap::new();
    let mut effects: Vec<Effect> = Vec::new();

    let rd_range = |v: &View<'_>, at: Addr| -> Range {
        Range { base: v.f32(at).unwrap_or(0.0), amp: v.f32(at.add(4)).unwrap_or(0.0) }
    };
    let rd_vec3_range = |v: &View<'_>, at: Addr| -> Vec3Range {
        Vec3Range {
            base: [v.f32(at).unwrap_or(0.0), v.f32(at.add(4)).unwrap_or(0.0), v.f32(at.add(8)).unwrap_or(0.0)],
            amp: [v.f32(at.add(12)).unwrap_or(0.0), v.f32(at.add(16)).unwrap_or(0.0), v.f32(at.add(20)).unwrap_or(0.0)],
        }
    };
    let rd_vis_state = |v: &View<'_>, at: Addr| -> VisState {
        // IW6 FxElemVisualState (40 bytes): +0x00 color[4] f32, +0x10 unlitHDRScale, +0x14 rotDelta, +0x18 rotTotal, +0x1c size[2], +0x24 scale
        let ch = |o: usize| (v.f32(at.add(o)).unwrap_or(1.0).clamp(0.0, 1.0) * 255.0).round() as u8;
        VisState {
            color: [ch(0), ch(4), ch(8), ch(12)],
            rotation_delta: v.f32(at.add(0x14)).unwrap_or(0.0),
            rotation_total: v.f32(at.add(0x18)).unwrap_or(0.0),
            size: [v.f32(at.add(0x1c)).unwrap_or(0.0), v.f32(at.add(0x20)).unwrap_or(0.0)],
            scale: v.f32(at.add(0x24)).unwrap_or(1.0),
        }
    };
    let rd_fx_ref = |v: &View<'_>, slot: Addr, names: &HashMap<u32, String>| -> Option<String> {
        if let Some(id) = v.asset_id_at_slot(slot) {
            if let Some(n) = names.get(&id) {
                let c = n.trim_start_matches(',').to_string();
                if !c.is_empty() {
                    return Some(c);
                }
            }
        }
        v.ptr(slot)
            .filter(|p| !p.is_null())
            .and_then(|p| v.cstr(p))
            .map(|s| s.trim_start_matches(',').to_string())
            .filter(|s| !s.is_empty())
    };

    let mut hook = |v: &View<'_>, ty: u32, hdr: Addr, id: u32| match ty {
        ASSET_IMAGE => {
            if let Some(n) = v.ptr(hdr.add(0x60)).and_then(|p| v.cstr(p)) {
                images.insert(id, n);
            }
        }
        ASSET_TECHNIQUE_SET => {
            if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                techsets.insert(id, n);
            }
        }
        ASSET_MATERIAL => {
            if let Some((m, _)) = read_iw6_material(v, hdr, &images, &techsets) {
                let key = m.name.trim_start_matches(',').to_string();
                mats_by_id.insert(id, (key.clone(), m.textures.clone(), m.state));
                mats.entry(key).or_insert_with(|| (m.textures.clone(), m.state));
                export_mats.insert(id, m);
            }
        }
        ASSET_XMODELSURFS => {
            xmodelsurfs.insert(id, read_iw6_xmodelsurfs(v, hdr));
        }
        ASSET_XMODEL => {
            if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                model_names.insert(id, n);
            }
            if let Some(m) = read_iw6_xmodel(v, hdr, &zone_name, &export_mats, &xmodelsurfs) {
                extracted_models.push(m);
            }
        }
        ASSET_FX => {
            let Some(name) = v.ptr(hdr).and_then(|p| v.cstr(p)) else { return };
            fx_names.insert(id, name.clone());
            let clean_name = name.trim_start_matches(',').to_string();
            if clean_name.is_empty() || name.starts_with(',') {
                return;
            }
            let flags = v.u32(hdr.add(0x08)).unwrap_or(0);
            let total_size = v.i32(hdr.add(0x0c)).unwrap_or(0);
            let looping_life_msec = v.i32(hdr.add(0x10)).unwrap_or(0);
            let looping = v.i32(hdr.add(0x14)).unwrap_or(0).max(0) as usize;
            let one_shot = v.i32(hdr.add(0x18)).unwrap_or(0).max(0) as usize;
            let emission = v.i32(hdr.add(0x1c)).unwrap_or(0).max(0) as usize;
            let total_elems = looping + one_shot + emission;
            let elem_ptr = v.ptr(hdr.add(0x38)).unwrap_or(Addr::NULL);
            let mut elems = Vec::with_capacity(total_elems);
            if total_elems > 0 && !elem_ptr.is_null() {
                for i in 0..total_elems {
                    let e = elem_ptr.add(i * 0x138);
                    let raw_flags = v.u32(e).unwrap_or(0);
                    let raw_type = v.u8(e.add(0xb4)).unwrap_or(0);
                    let elem_type = ElemType::from_iw6(raw_type);
                    let vis_count_def = v.u8(e.add(0xb6)).unwrap_or(0) as usize;
                    let vel_count = v.u8(e.add(0xb7)).unwrap_or(0) as usize + 1;
                    let vis_count = v.u8(e.add(0xb8)).unwrap_or(0) as usize + 1;

                    let vel_ptr = v.ptr(e.add(0xc0)).unwrap_or(Addr::NULL);
                    let vel = if !vel_ptr.is_null() {
                        (0..vel_count)
                            .map(|k| {
                                let o = vel_ptr.add(k * 96);
                                VelSample {
                                    local_velocity: rd_vec3_range(v, o),
                                    local_delta: rd_vec3_range(v, o.add(24)),
                                    world_velocity: rd_vec3_range(v, o.add(48)),
                                    world_delta: rd_vec3_range(v, o.add(72)),
                                }
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };

                    let vis_ptr = v.ptr(e.add(0xc8)).unwrap_or(Addr::NULL);
                    let vis = if !vis_ptr.is_null() {
                        (0..vis_count)
                            .map(|k| {
                                let o = vis_ptr.add(k * 80);
                                VisSample { base: rd_vis_state(v, o), amp: rd_vis_state(v, o.add(40)) }
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };

                    let mut visuals = Vec::new();
                    let read_visual_slot = |slot: Addr| -> Visual {
                        match elem_type {
                            ElemType::Model => v
                                .asset_id_at_slot(slot)
                                .and_then(|mid| model_names.get(&mid))
                                .map(|s| s.trim_start_matches(',').to_string())
                                .filter(|s| !s.is_empty())
                                .map(Visual::Model)
                                .unwrap_or(Visual::None),
                            ElemType::Runner => rd_fx_ref(v, slot, &fx_names).map(Visual::Name).unwrap_or(Visual::None),
                            ElemType::Sound => v
                                .ptr(slot)
                                .and_then(|p| v.cstr(p))
                                .filter(|s| !s.is_empty())
                                .map(Visual::Name)
                                .unwrap_or(Visual::None),
                            ElemType::OmniLight | ElemType::SpotLight => Visual::None,
                            _ => {
                                if let Some(mid) = v.asset_id_at_slot(slot) {
                                    if let Some((mname, textures, state)) = mats_by_id.get(&mid) {
                                        return Visual::Material {
                                            name: mname.clone(),
                                            textures: textures.clone(),
                                            state: *state,
                                        };
                                    }
                                }
                                Visual::None
                            }
                        }
                    };
                    let vis_slot = e.add(0xd0);
                    if elem_type == ElemType::Decal {
                        if let Some(arr) = v.ptr(vis_slot).filter(|p| !p.is_null()) {
                            for k in 0..vis_count_def.min(64) {
                                let slot = arr.add(k * 24);
                                let vis0 = read_visual_slot(slot);
                                visuals.push(if matches!(vis0, Visual::None) { read_visual_slot(slot.add(8)) } else { vis0 });
                            }
                        }
                    } else if vis_count_def > 1 {
                        if let Some(arr) = v.ptr(vis_slot).filter(|p| !p.is_null()) {
                            for k in 0..vis_count_def.min(64) {
                                visuals.push(read_visual_slot(arr.add(k * 8)));
                            }
                        }
                    } else if vis_count_def == 1 {
                        visuals.push(read_visual_slot(vis_slot));
                    }

                    let ext_ptr = v.ptr(e.add(0x118)).unwrap_or(Addr::NULL);
                    let trail = (elem_type == ElemType::Trail && !ext_ptr.is_null()).then(|| {
                        let inv_split_dist = v.f32(ext_ptr.add(0x08)).unwrap_or(0.0);
                        let vcnt = v.u32(ext_ptr.add(0x14)).unwrap_or(0).min(256) as usize;
                        let vptr = v.ptr(ext_ptr.add(0x18)).unwrap_or(Addr::NULL);
                        let verts = if !vptr.is_null() {
                            (0..vcnt)
                                .map(|k| {
                                    let o = vptr.add(k * 24);
                                    [v.f32(o).unwrap_or(0.0), v.f32(o.add(4)).unwrap_or(0.0), v.f32(o.add(16)).unwrap_or(0.0)]
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };
                        let icnt = v.u32(ext_ptr.add(0x20)).unwrap_or(0).min(1024) as usize;
                        let iptr = v.ptr(ext_ptr.add(0x28)).unwrap_or(Addr::NULL);
                        let indices = if !iptr.is_null() {
                            (0..icnt).filter_map(|k| v.u16(iptr.add(k * 2))).collect()
                        } else {
                            Vec::new()
                        };
                        Trail {
                            scroll_time_msec: v.i32(ext_ptr).unwrap_or(0),
                            repeat_dist: v.i32(ext_ptr.add(4)).unwrap_or(0),
                            inv_split_dist,
                            inv_split_arc_dist: v.f32(ext_ptr.add(0x0c)).unwrap_or(0.0),
                            inv_split_time: v.f32(ext_ptr.add(0x10)).unwrap_or(0.0),
                            verts,
                            indices,
                        }
                    });
                    let fountain = (elem_type == ElemType::SparkFountain && !ext_ptr.is_null()).then(|| Fountain {
                        gravity: v.f32(ext_ptr).unwrap_or(0.0),
                        bounce_frac: v.f32(ext_ptr.add(4)).unwrap_or(0.0),
                        bounce_rand: v.f32(ext_ptr.add(8)).unwrap_or(0.0),
                        spark_spacing: v.f32(ext_ptr.add(12)).unwrap_or(0.0),
                        spark_length: v.f32(ext_ptr.add(16)).unwrap_or(0.0),
                        spark_count: v.i32(ext_ptr.add(20)).unwrap_or(0),
                        loop_time: v.f32(ext_ptr.add(24)).unwrap_or(0.0),
                        vel_min: v.f32(ext_ptr.add(28)).unwrap_or(0.0),
                        vel_max: v.f32(ext_ptr.add(32)).unwrap_or(0.0),
                        vel_cone_frac: v.f32(ext_ptr.add(36)).unwrap_or(0.0),
                        rest_speed: v.f32(ext_ptr.add(40)).unwrap_or(0.0),
                        boost_time: v.f32(ext_ptr.add(44)).unwrap_or(0.0),
                        boost_factor: v.f32(ext_ptr.add(48)).unwrap_or(0.0),
                    });

                    let pair_i32 = |off: usize| [v.i32(e.add(off)).unwrap_or(0), v.i32(e.add(off + 4)).unwrap_or(0)];
                    let r3 = |off: usize| [rd_range(v, e.add(off)), rd_range(v, e.add(off + 8)), rd_range(v, e.add(off + 16))];
                    let coll_bounds = [
                        v.f32(e.add(0xd8)).unwrap_or(0.0),
                        v.f32(e.add(0xdc)).unwrap_or(0.0),
                        v.f32(e.add(0xe0)).unwrap_or(0.0),
                        v.f32(e.add(0xe4)).unwrap_or(0.0),
                        v.f32(e.add(0xe8)).unwrap_or(0.0),
                        v.f32(e.add(0xec)).unwrap_or(0.0),
                    ];
                    elems.push(Elem {
                        flags: raw_flags,
                        elem_type,
                        spawn: pair_i32(0x08),
                        spawn_range: rd_range(v, e.add(0x10)),
                        fade_in: rd_range(v, e.add(0x18)),
                        fade_out: rd_range(v, e.add(0x20)),
                        cull_radius: v.f32(e.add(0x28)).unwrap_or(0.0),
                        delay_msec: pair_i32(0x2c),
                        life_msec: pair_i32(0x34),
                        origin: r3(0x3c),
                        offset_radius: rd_range(v, e.add(0x54)),
                        offset_height: rd_range(v, e.add(0x5c)),
                        angles: r3(0x64),
                        angular_velocity: r3(0x7c),
                        initial_rotation: rd_range(v, e.add(0x94)),
                        gravity: rd_range(v, e.add(0x9c)),
                        reflection: rd_range(v, e.add(0xa4)),
                        atlas: Atlas {
                            behavior: v.u8(e.add(0xac)).unwrap_or(0),
                            index: v.u8(e.add(0xad)).unwrap_or(0),
                            fps: v.u8(e.add(0xae)).unwrap_or(0),
                            loop_count: v.u8(e.add(0xaf)).unwrap_or(0),
                            col_bits: v.u8(e.add(0xb0)).unwrap_or(0),
                            row_bits: v.u8(e.add(0xb1)).unwrap_or(0),
                            entry_count: v.u16(e.add(0xb2)).unwrap_or(0) as i16,
                        },
                        vel,
                        vis,
                        visuals,
                        coll_bounds,
                        on_impact: rd_fx_ref(v, e.add(0xf0), &fx_names),
                        on_death: rd_fx_ref(v, e.add(0xf8), &fx_names),
                        emitted: rd_fx_ref(v, e.add(0x100), &fx_names),
                        emit_dist: rd_range(v, e.add(0x108)),
                        emit_dist_variance: rd_range(v, e.add(0x110)),
                        trail,
                        fountain,
                        sort_order: v.u8(e.add(0x120)).unwrap_or(0),
                        lighting_frac: v.u8(e.add(0x121)).unwrap_or(0),
                    });
                }
            }
            effects.push(Effect {
                name: clean_name,
                flags,
                total_size,
                looping_life_msec,
                looping,
                one_shot,
                emission,
                elems,
                zone: zone_name.clone(),
            });
        }
        _ => {}
    };
    let _ = iw6_walk::walk_with(&zone, Some(&mut hook));

    let wanted: std::collections::HashSet<String> = effects
        .iter()
        .flat_map(|e| e.elems.iter().filter(|el| el.elem_type == ElemType::Model).flat_map(|el| el.visuals.iter()))
        .filter_map(|v| if let Visual::Model(m) = v { Some(m.to_ascii_lowercase()) } else { None })
        .collect();
    let mut models: HashMap<String, Arc<LoadedModel>> = HashMap::new();
    for m in extracted_models {
        let key = m.name.trim_start_matches(',').to_ascii_lowercase();
        if wanted.contains(&key) && !models.contains_key(&key) {
            let (model, textures, states) = m.to_viewer_model(0);
            if !model.surfaces.is_empty() {
                models.insert(key, Arc::new(LoadedModel { model, textures, states }));
            }
        }
    }
    Ok((effects, mats, models))
}

/// Reads effects, materials, and debris models from a Call of Duty: Infinite Warfare (`iw7`, v1619) fastfile.
pub fn read_iw7_zone_fx(path: &Path) -> Result<(Vec<Effect>, MaterialTable, HashMap<String, Arc<LoadedModel>>)> {
    use crate::zone::iw7;
    use crate::zone::iw7_assets::{read_iw7_material, read_iw7_xmodel, read_iw7_xmodelsurfs};
    use crate::zone::iw7_walk::{
        self, ASSET_FX, ASSET_IMAGE, ASSET_MATERIAL, ASSET_TECHNIQUE_SET, ASSET_VFX, ASSET_XMODEL,
        ASSET_XMODEL_SURFS, Addr, View,
    };

    let zone = iw7::open(path)?;
    let zone_name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();

    let mut images: HashMap<u32, String> = HashMap::new();
    let mut techsets: HashMap<u32, String> = HashMap::new();
    let mut mats_by_id: HashMap<u32, (String, SurfaceTextures, Option<MaterialState>)> = HashMap::new();
    let mut export_mats: HashMap<u32, crate::export::ExportMaterial> = HashMap::new();
    let mut export_mats_by_name = crate::zone::iw7_assets::preload_techset_materials(path);
    let mut mats: MaterialTable = export_mats_by_name
        .values()
        .map(|m| (m.name.trim_start_matches(',').to_string(), (m.textures.clone(), m.state)))
        .collect();
    let mut xmodelsurfs: HashMap<u32, Vec<crate::export::Part>> = HashMap::new();
    let mut model_names: HashMap<u32, String> = HashMap::new();
    let mut extracted_models: Vec<crate::zone::iw_assets::ExtractedModel> = Vec::new();
    let mut fx_names: HashMap<u32, String> = HashMap::new();
    let mut effects: Vec<Effect> = Vec::new();

    let rd_range = |v: &View<'_>, at: Addr| -> Range {
        Range { base: v.f32(at).unwrap_or(0.0), amp: v.f32(at.add(4)).unwrap_or(0.0) }
    };
    let rd_vec3_range = |v: &View<'_>, at: Addr| -> Vec3Range {
        Vec3Range {
            base: [v.f32(at).unwrap_or(0.0), v.f32(at.add(4)).unwrap_or(0.0), v.f32(at.add(8)).unwrap_or(0.0)],
            amp: [v.f32(at.add(12)).unwrap_or(0.0), v.f32(at.add(16)).unwrap_or(0.0), v.f32(at.add(20)).unwrap_or(0.0)],
        }
    };
    let rd_vis_state = |v: &View<'_>, at: Addr| -> VisState {
        // IW7 FxElemVisualState (36 bytes): +0x00 color[4] f32, +0x10 rotDelta, +0x14 rotTotal, +0x18 size[2], +0x20 scale
        let ch = |o: usize| (v.f32(at.add(o)).unwrap_or(1.0).clamp(0.0, 1.0) * 255.0).round() as u8;
        VisState {
            color: [ch(0), ch(4), ch(8), ch(12)],
            rotation_delta: v.f32(at.add(0x10)).unwrap_or(0.0),
            rotation_total: v.f32(at.add(0x14)).unwrap_or(0.0),
            size: [v.f32(at.add(0x18)).unwrap_or(0.0), v.f32(at.add(0x1c)).unwrap_or(0.0)],
            scale: v.f32(at.add(0x20)).unwrap_or(1.0),
        }
    };
    let rd_fx_ref = |v: &View<'_>, slot: Addr, names: &HashMap<u32, String>| -> Option<String> {
        if let Some(id) = v.asset_id_at_slot(slot) {
            if let Some(n) = names.get(&id) {
                let c = n.trim_start_matches(',').to_string();
                if !c.is_empty() {
                    return Some(c);
                }
            }
        }
        v.ptr(slot)
            .filter(|p| !p.is_null())
            .and_then(|p| v.cstr(p))
            .map(|s| s.trim_start_matches(',').to_string())
            .filter(|s| !s.is_empty())
    };

    let mut hook = |v: &View<'_>, ty: u32, hdr: Addr, id: u32| match ty {
        ASSET_IMAGE => {
            if let Some(n) = v.ptr(hdr.add(0x68)).and_then(|p| v.cstr(p)) {
                images.insert(id, n);
            }
        }
        ASSET_TECHNIQUE_SET => {
            if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                techsets.insert(id, n);
            }
        }
        ASSET_MATERIAL => {
            if let Some((m, _)) = read_iw7_material(v, hdr, &images, &techsets) {
                let key = m.name.trim_start_matches(',').to_string();
                let lower = key.to_ascii_lowercase();
                let is_stub = v.ptr(hdr).and_then(|p| v.cstr(p)).is_some_and(|s| s.starts_with(','));
                let resolved = if is_stub {
                    export_mats_by_name.get(&lower).cloned().unwrap_or(m)
                } else {
                    if m.textures.color.is_some() || !export_mats_by_name.contains_key(&lower) {
                        export_mats_by_name.insert(lower, m.clone());
                    }
                    m
                };
                mats_by_id.insert(id, (key.clone(), resolved.textures.clone(), resolved.state));
                mats.entry(key).or_insert_with(|| (resolved.textures.clone(), resolved.state));
                export_mats.insert(id, resolved);
            }
        }
        ASSET_XMODEL_SURFS => {
            xmodelsurfs.insert(id, read_iw7_xmodelsurfs(v, hdr));
        }
        ASSET_XMODEL => {
            if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                model_names.insert(id, n);
            }
            if let Some(m) = read_iw7_xmodel(v, hdr, &zone_name, &export_mats, &xmodelsurfs) {
                extracted_models.push(m);
            }
        }
        ASSET_FX => {
            let Some(name) = v.ptr(hdr).and_then(|p| v.cstr(p)) else { return };
            fx_names.insert(id, name.clone());
            let clean_name = name.trim_start_matches(',').to_string();
            if clean_name.is_empty() || name.starts_with(',') {
                return;
            }
            let flags = v.u32(hdr.add(0x08)).unwrap_or(0);
            let total_size = v.i32(hdr.add(0x0c)).unwrap_or(0);
            let looping_life_msec = v.i32(hdr.add(0x10)).unwrap_or(0);
            let looping = v.i32(hdr.add(0x14)).unwrap_or(0).max(0) as usize;
            let one_shot = v.i32(hdr.add(0x18)).unwrap_or(0).max(0) as usize;
            let emission = v.i32(hdr.add(0x1c)).unwrap_or(0).max(0) as usize;
            let total_elems = looping + one_shot + emission;
            let elem_ptr = v.ptr(hdr.add(0x38)).unwrap_or(Addr::NULL);
            let mut elems = Vec::with_capacity(total_elems);
            if total_elems > 0 && !elem_ptr.is_null() {
                for i in 0..total_elems {
                    let e = elem_ptr.add(i * 0x130);
                    let raw_flags = v.u32(e).unwrap_or(0);
                    let raw_type = v.u8(e.add(0xb6)).unwrap_or(0);
                    let elem_type = ElemType::from_iw7(raw_type);
                    let vis_count_def = v.u8(e.add(0xb7)).unwrap_or(0) as usize;
                    let vel_count = v.u8(e.add(0xb8)).unwrap_or(0) as usize + 1;
                    let vis_count = v.u8(e.add(0xb9)).unwrap_or(0) as usize + 1;

                    let vel_ptr = v.ptr(e.add(0xc0)).unwrap_or(Addr::NULL);
                    let vel = if !vel_ptr.is_null() {
                        (0..vel_count)
                            .map(|k| {
                                let o = vel_ptr.add(k * 96);
                                VelSample {
                                    local_velocity: rd_vec3_range(v, o),
                                    local_delta: rd_vec3_range(v, o.add(24)),
                                    world_velocity: rd_vec3_range(v, o.add(48)),
                                    world_delta: rd_vec3_range(v, o.add(72)),
                                }
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };

                    let vis_ptr = v.ptr(e.add(0xc8)).unwrap_or(Addr::NULL);
                    let vis = if !vis_ptr.is_null() {
                        (0..vis_count)
                            .map(|k| {
                                let o = vis_ptr.add(k * 72);
                                VisSample { base: rd_vis_state(v, o), amp: rd_vis_state(v, o.add(36)) }
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };

                    let mut visuals = Vec::new();
                    let read_visual_slot = |slot: Addr| -> Visual {
                        match elem_type {
                            ElemType::Model => v
                                .asset_id_at_slot(slot)
                                .and_then(|mid| model_names.get(&mid))
                                .map(|s| s.trim_start_matches(',').to_string())
                                .filter(|s| !s.is_empty())
                                .map(Visual::Model)
                                .unwrap_or(Visual::None),
                            ElemType::Runner => rd_fx_ref(v, slot, &fx_names).map(Visual::Name).unwrap_or(Visual::None),
                            ElemType::Sound => v
                                .ptr(slot)
                                .and_then(|p| v.cstr(p))
                                .filter(|s| !s.is_empty())
                                .map(Visual::Name)
                                .unwrap_or(Visual::None),
                            ElemType::OmniLight | ElemType::SpotLight => Visual::None,
                            _ => {
                                if let Some(mid) = v.asset_id_at_slot(slot) {
                                    if let Some((mname, textures, state)) = mats_by_id.get(&mid) {
                                        return Visual::Material {
                                            name: mname.clone(),
                                            textures: textures.clone(),
                                            state: *state,
                                        };
                                    }
                                }
                                Visual::None
                            }
                        }
                    };
                    let vis_slot = e.add(0xd0);
                    if elem_type == ElemType::Decal {
                        if let Some(arr) = v.ptr(vis_slot).filter(|p| !p.is_null()) {
                            for k in 0..vis_count_def.min(64) {
                                let slot = arr.add(k * 24);
                                let vis0 = read_visual_slot(slot);
                                visuals.push(if matches!(vis0, Visual::None) { read_visual_slot(slot.add(8)) } else { vis0 });
                            }
                        }
                    } else if vis_count_def > 1 {
                        if let Some(arr) = v.ptr(vis_slot).filter(|p| !p.is_null()) {
                            for k in 0..vis_count_def.min(64) {
                                visuals.push(read_visual_slot(arr.add(k * 8)));
                            }
                        }
                    } else if vis_count_def == 1 {
                        visuals.push(read_visual_slot(vis_slot));
                    }

                    let ext_ptr = v.ptr(e.add(0x118)).unwrap_or(Addr::NULL);
                    let trail = (elem_type == ElemType::Trail && !ext_ptr.is_null()).then(|| {
                        let inv_split_dist = v.f32(ext_ptr.add(0x08)).unwrap_or(0.0);
                        let vcnt = v.u32(ext_ptr.add(0x14)).unwrap_or(0).min(256) as usize;
                        let vptr = v.ptr(ext_ptr.add(0x18)).unwrap_or(Addr::NULL);
                        let verts = if !vptr.is_null() {
                            (0..vcnt)
                                .map(|k| {
                                    let o = vptr.add(k * 24);
                                    [v.f32(o).unwrap_or(0.0), v.f32(o.add(4)).unwrap_or(0.0), v.f32(o.add(16)).unwrap_or(0.0)]
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };
                        let icnt = v.u32(ext_ptr.add(0x20)).unwrap_or(0).min(1024) as usize;
                        let iptr = v.ptr(ext_ptr.add(0x28)).unwrap_or(Addr::NULL);
                        let indices = if !iptr.is_null() {
                            (0..icnt).filter_map(|k| v.u16(iptr.add(k * 2))).collect()
                        } else {
                            Vec::new()
                        };
                        Trail {
                            scroll_time_msec: v.i32(ext_ptr).unwrap_or(0),
                            repeat_dist: v.i32(ext_ptr.add(4)).unwrap_or(0),
                            inv_split_dist,
                            inv_split_arc_dist: v.f32(ext_ptr.add(0x0c)).unwrap_or(0.0),
                            inv_split_time: v.f32(ext_ptr.add(0x10)).unwrap_or(0.0),
                            verts,
                            indices,
                        }
                    });
                    let fountain = (elem_type == ElemType::SparkFountain && !ext_ptr.is_null()).then(|| Fountain {
                        gravity: v.f32(ext_ptr).unwrap_or(0.0),
                        bounce_frac: v.f32(ext_ptr.add(4)).unwrap_or(0.0),
                        bounce_rand: v.f32(ext_ptr.add(8)).unwrap_or(0.0),
                        spark_spacing: v.f32(ext_ptr.add(12)).unwrap_or(0.0),
                        spark_length: v.f32(ext_ptr.add(16)).unwrap_or(0.0),
                        spark_count: v.i32(ext_ptr.add(20)).unwrap_or(0),
                        loop_time: v.f32(ext_ptr.add(24)).unwrap_or(0.0),
                        vel_min: v.f32(ext_ptr.add(28)).unwrap_or(0.0),
                        vel_max: v.f32(ext_ptr.add(32)).unwrap_or(0.0),
                        vel_cone_frac: v.f32(ext_ptr.add(36)).unwrap_or(0.0),
                        rest_speed: v.f32(ext_ptr.add(40)).unwrap_or(0.0),
                        boost_time: v.f32(ext_ptr.add(44)).unwrap_or(0.0),
                        boost_factor: v.f32(ext_ptr.add(48)).unwrap_or(0.0),
                    });

                    let pair_i32 = |off: usize| [v.i32(e.add(off)).unwrap_or(0), v.i32(e.add(off + 4)).unwrap_or(0)];
                    let r3 = |off: usize| [rd_range(v, e.add(off)), rd_range(v, e.add(off + 8)), rd_range(v, e.add(off + 16))];
                    let coll_bounds = [
                        v.f32(e.add(0xd8)).unwrap_or(0.0),
                        v.f32(e.add(0xdc)).unwrap_or(0.0),
                        v.f32(e.add(0xe0)).unwrap_or(0.0),
                        v.f32(e.add(0xe4)).unwrap_or(0.0),
                        v.f32(e.add(0xe8)).unwrap_or(0.0),
                        v.f32(e.add(0xec)).unwrap_or(0.0),
                    ];
                    elems.push(Elem {
                        flags: raw_flags,
                        elem_type,
                        spawn: pair_i32(0x08),
                        spawn_range: rd_range(v, e.add(0x10)),
                        fade_in: rd_range(v, e.add(0x18)),
                        fade_out: rd_range(v, e.add(0x20)),
                        cull_radius: v.f32(e.add(0x28)).unwrap_or(0.0),
                        delay_msec: pair_i32(0x2c),
                        life_msec: pair_i32(0x34),
                        origin: r3(0x3c),
                        offset_radius: rd_range(v, e.add(0x54)),
                        offset_height: rd_range(v, e.add(0x5c)),
                        angles: r3(0x64),
                        angular_velocity: r3(0x7c),
                        initial_rotation: rd_range(v, e.add(0x94)),
                        gravity: rd_range(v, e.add(0x9c)),
                        reflection: rd_range(v, e.add(0xa4)),
                        atlas: Atlas {
                            behavior: v.u8(e.add(0xac)).unwrap_or(0),
                            index: v.u8(e.add(0xad)).unwrap_or(0),
                            fps: v.u8(e.add(0xae)).unwrap_or(0),
                            loop_count: v.u8(e.add(0xb0)).unwrap_or(0),
                            col_bits: v.u8(e.add(0xb1)).unwrap_or(0),
                            row_bits: v.u8(e.add(0xb2)).unwrap_or(0),
                            entry_count: v.u16(e.add(0xb4)).unwrap_or(0) as i16,
                        },
                        vel,
                        vis,
                        visuals,
                        coll_bounds,
                        on_impact: rd_fx_ref(v, e.add(0xf0), &fx_names),
                        on_death: rd_fx_ref(v, e.add(0xf8), &fx_names),
                        emitted: rd_fx_ref(v, e.add(0x100), &fx_names),
                        emit_dist: rd_range(v, e.add(0x108)),
                        emit_dist_variance: rd_range(v, e.add(0x110)),
                        trail,
                        fountain,
                        sort_order: v.u8(e.add(0x120)).unwrap_or(0),
                        lighting_frac: v.u8(e.add(0x121)).unwrap_or(0),
                    });
                }
            }
            effects.push(Effect {
                name: clean_name,
                flags,
                total_size,
                looping_life_msec,
                looping,
                one_shot,
                emission,
                elems,
                zone: zone_name.clone(),
            });
        }
        ASSET_VFX => {
            // IW7 native ParticleSystemDef (0x80 bytes): translate each ParticleEmitterDef into an Elem
            // carrying its resolved materials, models, sounds, lights, and child VFX runners.
            let Some(name) = v.ptr(hdr).and_then(|p| v.cstr(p)) else { return };
            fx_names.insert(id, name.clone());
            let clean_name = name.trim_start_matches(',').to_string();
            if clean_name.is_empty() || name.starts_with(',') {
                return;
            }
            let flags = v.u32(hdr.add(0x24)).unwrap_or(0);
            let cull_radius = v.f32(hdr.add(0x30)).unwrap_or(0.0);
            let n_emit = v.i32(hdr.add(0x1c)).unwrap_or(0).clamp(0, 256) as usize;
            let emits_ptr = v.ptr(hdr.add(0x08)).unwrap_or(Addr::NULL);
            let mut elems = Vec::with_capacity(n_emit);
            if n_emit > 0 && !emits_ptr.is_null() {
                for i in 0..n_emit {
                    let em = emits_ptr.add(i * 144);
                    let mut elem_type = ElemType::Billboard;
                    let mut visuals: Vec<Visual> = Vec::new();
                    let n_st = v.i32(em.add(0x08)).unwrap_or(0).clamp(0, 32) as usize;
                    if let Some(states) = v.ptr(em).filter(|p| !p.is_null()) {
                        for j in 0..n_st {
                            let st = states.add(j * 32);
                            let Some(groups) = v.ptr(st).filter(|p| !p.is_null()) else { continue };
                            for g_idx in 0..3usize {
                                let g = groups.add(g_idx * 16);
                                let n_mod = v.i32(g.add(0x08)).unwrap_or(0).clamp(0, 64) as usize;
                                let Some(mods) = v.ptr(g).filter(|p| !p.is_null()) else { continue };
                                for k in 0..n_mod {
                                    let m = mods.add(k * 160);
                                    let mty = v.u16(m).unwrap_or(0);
                                    let list_off = match mty {
                                        2 => Some(0x70usize),
                                        5 => Some(0x30),
                                        8 => Some(0x18),
                                        9 => Some(0x50),
                                        10 | 12 | 20 | 21 => Some(0x20),
                                        26 => Some(0x38),
                                        48..=53 => Some(0x28),
                                        _ => None,
                                    };
                                    let Some(loff) = list_off else { continue };
                                    let list = m.add(loff);
                                    let cnt = v.i32(list.add(0x08)).unwrap_or(0).clamp(0, 32) as usize;
                                    let arr = v.ptr(list).unwrap_or(Addr::NULL);
                                    match mty {
                                        10 => {
                                            if !arr.is_null() {
                                                for idx in 0..cnt {
                                                    if let Some(mid) = v.asset_id_at_slot(arr.add(idx * 32)) {
                                                        if let Some((mn, tex, st)) = mats_by_id.get(&mid) {
                                                            visuals.push(Visual::Material {
                                                                name: mn.clone(),
                                                                textures: tex.clone(),
                                                                state: *st,
                                                            });
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        5 => {
                                            elem_type = ElemType::Decal;
                                            if !arr.is_null() {
                                                for idx in 0..cnt {
                                                    let item = arr.add(idx * 32);
                                                    for slot_i in 0..3usize {
                                                        if let Some(mid) = v.asset_id_at_slot(item.add(slot_i * 8)) {
                                                            if let Some((mn, tex, st)) = mats_by_id.get(&mid) {
                                                                visuals.push(Visual::Material {
                                                                    name: mn.clone(),
                                                                    textures: tex.clone(),
                                                                    state: *st,
                                                                });
                                                                break;
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        12 | 26 => {
                                            elem_type = ElemType::Model;
                                            if !arr.is_null() {
                                                for idx in 0..cnt {
                                                    if let Some(mid) = v.asset_id_at_slot(arr.add(idx * 32)) {
                                                        if let Some(mn) = model_names.get(&mid) {
                                                            let clean = mn.trim_start_matches(',').to_string();
                                                            if !clean.is_empty() {
                                                                visuals.push(Visual::Model(clean));
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        8 | 9 => {
                                            elem_type = ElemType::OmniLight;
                                        }
                                        21 => {
                                            elem_type = ElemType::Sound;
                                            if !arr.is_null() {
                                                for idx in 0..cnt {
                                                    if let Some(s) = v.ptr(arr.add(idx * 32)).and_then(|p| v.cstr(p)).filter(|s| !s.is_empty()) {
                                                        visuals.push(Visual::Name(s));
                                                    }
                                                }
                                            }
                                        }
                                        2 | 20 | 48..=53 => {
                                            elem_type = ElemType::Runner;
                                            if !arr.is_null() {
                                                for idx in 0..cnt {
                                                    if let Some(rn) = rd_fx_ref(v, arr.add(idx * 32), &fx_names) {
                                                        visuals.push(Visual::Name(rn));
                                                    }
                                                }
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                    let zero_range = Range { base: 0.0, amp: 0.0 };
                    elems.push(Elem {
                        flags: 0,
                        elem_type,
                        spawn: [1, 0],
                        spawn_range: zero_range,
                        fade_in: zero_range,
                        fade_out: zero_range,
                        cull_radius,
                        delay_msec: [0, 0],
                        life_msec: [1000, 0],
                        origin: [zero_range; 3],
                        offset_radius: zero_range,
                        offset_height: zero_range,
                        angles: [zero_range; 3],
                        angular_velocity: [zero_range; 3],
                        initial_rotation: zero_range,
                        gravity: zero_range,
                        reflection: zero_range,
                        atlas: Atlas { behavior: 0, index: 0, fps: 0, loop_count: 0, col_bits: 0, row_bits: 0, entry_count: 1 },
                        vel: Vec::new(),
                        vis: vec![VisSample {
                            base: VisState { color: [255, 255, 255, 255], rotation_delta: 0.0, rotation_total: 0.0, size: [12.0, 12.0], scale: 1.0 },
                            amp: VisState { color: [0, 0, 0, 0], rotation_delta: 0.0, rotation_total: 0.0, size: [0.0, 0.0], scale: 0.0 },
                        }],
                        visuals,
                        coll_bounds: [0.0; 6],
                        on_impact: None,
                        on_death: None,
                        emitted: None,
                        emit_dist: zero_range,
                        emit_dist_variance: zero_range,
                        trail: None,
                        fountain: None,
                        sort_order: 0,
                        lighting_frac: 0,
                    });
                }
            }
            effects.push(Effect {
                name: clean_name,
                flags,
                total_size: 0,
                looping_life_msec: 0,
                looping: 0,
                one_shot: elems.len(),
                emission: 0,
                elems,
                zone: zone_name.clone(),
            });
        }
        _ => {}
    };
    let _ = iw7_walk::walk_with(&zone, Some(&mut hook));

    let wanted: std::collections::HashSet<String> = effects
        .iter()
        .flat_map(|e| e.elems.iter().filter(|el| el.elem_type == ElemType::Model).flat_map(|el| el.visuals.iter()))
        .filter_map(|v| if let Visual::Model(m) = v { Some(m.to_ascii_lowercase()) } else { None })
        .collect();
    let mut models: HashMap<String, Arc<LoadedModel>> = HashMap::new();
    for m in extracted_models {
        let key = m.name.trim_start_matches(',').to_ascii_lowercase();
        if wanted.contains(&key) && !models.contains_key(&key) {
            let (model, textures, states) = m.to_viewer_model(0);
            if !model.surfaces.is_empty() {
                models.insert(key, Arc::new(LoadedModel { model, textures, states }));
            }
        }
    }
    Ok((effects, mats, models))
}

/// Reads effects, materials, and zone-embedded debris models from an IW3, IW4, IW5, or T6 fastfile via `schema_walk`.
pub fn read_schema_zone(
    game: crate::zone::schema_walk::Game,
    path: &Path,
) -> Result<(Vec<Effect>, MaterialTable, HashMap<String, Arc<LoadedModel>>)> {
    use crate::zone::schema_walk::{Game, View, ZoneImage, walk_with};

    let zone = ZoneImage::open_shared(game, path)?;
    let zone_name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();

    let mut images: HashMap<u32, String> = HashMap::new();
    let mut mats_by_id: HashMap<u32, (String, SurfaceTextures, Option<MaterialState>)> = HashMap::new();
    let mut mats: MaterialTable = HashMap::new();
    let mut model_names: HashMap<u32, String> = HashMap::new();
    let mut fx_names: HashMap<u32, String> = HashMap::new();
    let mut effects: Vec<Effect> = Vec::new();

    let rd_range = |v: &View<'_, '_>, at: u32| -> Range {
        Range {
            base: v.f32(at).unwrap_or(0.0),
            amp: v.f32(at + 4).unwrap_or(0.0),
        }
    };
    let rd_vec3_range = |v: &View<'_, '_>, at: u32| -> Vec3Range {
        Vec3Range {
            base: [v.f32(at).unwrap_or(0.0), v.f32(at + 4).unwrap_or(0.0), v.f32(at + 8).unwrap_or(0.0)],
            amp: [v.f32(at + 12).unwrap_or(0.0), v.f32(at + 16).unwrap_or(0.0), v.f32(at + 20).unwrap_or(0.0)],
        }
    };
    let rd_vis_state = |v: &View<'_, '_>, at: u32| -> VisState {
        let color = v.bytes(at, 4).map(|b| [b[0], b[1], b[2], b[3]]).unwrap_or([255, 255, 255, 255]);
        VisState {
            color,
            rotation_delta: v.f32(at + 4).unwrap_or(0.0),
            rotation_total: v.f32(at + 8).unwrap_or(0.0),
            size: [v.f32(at + 12).unwrap_or(0.0), v.f32(at + 16).unwrap_or(0.0)],
            scale: v.f32(at + 20).unwrap_or(1.0),
        }
    };
    let rd_fx_ref = |v: &View<'_, '_>, slot: u32, fx_names: &HashMap<u32, String>| -> Option<String> {
        if let Some(id) = v.asset_id_at_slot(slot) {
            if let Some(n) = fx_names.get(&id) {
                return Some(n.trim_start_matches(',').to_string());
            }
        }
        let p = v.ptr(slot).filter(|&p| p != 0)?;
        v.ptr(p)
            .and_then(|np| v.cstr(np))
            .or_else(|| v.cstr(p))
            .map(|s| s.trim_start_matches(',').to_string())
            .filter(|s| !s.is_empty())
    };

    let mut hook = |v: &View<'_, '_>, ty: &str, hdr: u32, id: u32| {
        match ty {
            "GfxImage" => {
                if let Some(off) = v.member("GfxImage", "name") {
                    if let Some(n) = v.ptr(hdr + off).and_then(|p| v.cstr(p)) {
                        images.insert(id, n);
                    }
                }
            }
            "Material" => {
                if let Some(m) = crate::zone::iw_assets::read_material_for_fx(v, hdr, &images) {
                    mats.entry(m.name.clone()).or_insert_with(|| (m.textures.clone(), m.state));
                    mats_by_id.insert(id, (m.name, m.textures, m.state));
                }
            }
            "XModel" => {
                if let Some(off) = v.member("XModel", "name") {
                    if let Some(n) = v.ptr(hdr + off).and_then(|p| v.cstr(p)) {
                        model_names.insert(id, n.trim_start_matches(',').to_string());
                    }
                }
            }
            "FxEffectDef" => {
                let Some(name) = v.member("FxEffectDef", "name").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p)) else {
                    return;
                };
                let clean_name = name.trim_start_matches(',').to_string();
                if clean_name.is_empty() {
                    return;
                }
                fx_names.insert(id, clean_name.clone());

                let (flags, looping, one_shot, emission) = if game == Game::T6 {
                    (
                        v.member("FxEffectDef", "flags").and_then(|o| v.u16(hdr + o)).unwrap_or(0) as u32,
                        v.member("FxEffectDef", "elemDefCountLooping").and_then(|o| v.u16(hdr + o)).unwrap_or(0) as usize,
                        v.member("FxEffectDef", "elemDefCountOneShot").and_then(|o| v.u16(hdr + o)).unwrap_or(0) as usize,
                        v.member("FxEffectDef", "elemDefCountEmission").and_then(|o| v.u16(hdr + o)).unwrap_or(0) as usize,
                    )
                } else {
                    let f = if game == Game::T5 {
                        v.member("FxEffectDef", "flags").and_then(|o| v.u8(hdr + o)).unwrap_or(0) as u32
                    } else {
                        v.member("FxEffectDef", "flags").and_then(|o| v.u32(hdr + o)).unwrap_or(0)
                    };
                    (
                        f,
                        v.member("FxEffectDef", "elemDefCountLooping").and_then(|o| v.u32(hdr + o)).unwrap_or(0) as i32 as usize,
                        v.member("FxEffectDef", "elemDefCountOneShot").and_then(|o| v.u32(hdr + o)).unwrap_or(0) as i32 as usize,
                        v.member("FxEffectDef", "elemDefCountEmission").and_then(|o| v.u32(hdr + o)).unwrap_or(0) as i32 as usize,
                    )
                };
                let total_size = v.member("FxEffectDef", "totalSize").and_then(|o| v.u32(hdr + o)).unwrap_or(0) as i32;
                let looping_life_msec = v.member("FxEffectDef", "msecLoopingLife").and_then(|o| v.u32(hdr + o)).unwrap_or(0) as i32;
                let elem_ptr = v.member("FxEffectDef", "elemDefs").and_then(|o| v.ptr(hdr + o)).unwrap_or(0);
                let elem_sz = v.struct_size("FxElemDef").unwrap_or(252);
                let total_elems = (looping + one_shot + emission).min(512);
                let psz = v.ptr_size();

                let mut elems = Vec::with_capacity(total_elems);
                if elem_ptr != 0 {
                    let fm = |n: &str| v.member("FxElemDef", n);
                    let vis_sample_sz = v.struct_size("FxElemVisStateSample").unwrap_or(48);
                    let vis_state_sz = v.struct_size("FxElemVisualState").unwrap_or(24);
                    let vel_sample_sz = v.struct_size("FxElemVelStateSample").unwrap_or(96);
                    let mark_stride = v.struct_size("FxElemMarkVisuals").unwrap_or(2 * psz);

                    for i in 0..total_elems {
                        let e = elem_ptr + i as u32 * elem_sz;
                        let raw_flags = fm("flags").and_then(|o| v.u32(e + o)).unwrap_or(0);
                        let raw_type = fm("elemType").and_then(|o| v.u8(e + o)).unwrap_or(0);
                        let elem_type = ElemType::from_schema(game, raw_type);
                        let vis_count_def = fm("visualCount").and_then(|o| v.u8(e + o)).unwrap_or(0) as u32;
                        let vel_count = fm("velIntervalCount").and_then(|o| v.u8(e + o)).unwrap_or(0) as u32 + 1;
                        let vis_count = fm("visStateIntervalCount").and_then(|o| v.u8(e + o)).unwrap_or(0) as u32 + 1;

                        let vel_ptr = fm("velSamples").and_then(|o| v.ptr(e + o)).unwrap_or(0);
                        let vel = if vel_ptr != 0 {
                            (0..vel_count)
                                .map(|k| {
                                    let o = vel_ptr + k * vel_sample_sz;
                                    VelSample {
                                        local_velocity: rd_vec3_range(v, o),
                                        local_delta: rd_vec3_range(v, o + 24),
                                        world_velocity: rd_vec3_range(v, o + 48),
                                        world_delta: rd_vec3_range(v, o + 72),
                                    }
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };

                        let vis_ptr = fm("visSamples").and_then(|o| v.ptr(e + o)).unwrap_or(0);
                        let vis = if vis_ptr != 0 {
                            (0..vis_count)
                                .map(|k| {
                                    let o = vis_ptr + k * vis_sample_sz;
                                    VisSample {
                                        base: rd_vis_state(v, o),
                                        amp: rd_vis_state(v, o + vis_state_sz),
                                    }
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };

                        let mut visuals = Vec::new();
                        if let Some(vis_off) = fm("visuals") {
                            let vis_slot = e + vis_off;
                            let read_visual_slot = |slot: u32| -> Visual {
                                match elem_type {
                                    ElemType::Model => {
                                        let mname = v
                                            .asset_id_at_slot(slot)
                                            .and_then(|mid| model_names.get(&mid).cloned())
                                            .or_else(|| v.ptr(slot).filter(|&p| p != 0).and_then(|p| v.ptr(p)).and_then(|np| v.cstr(np)));
                                        match mname {
                                            Some(n) if !n.is_empty() => Visual::Model(n.trim_start_matches(',').to_string()),
                                            _ => Visual::None,
                                        }
                                    }
                                    ElemType::Runner => match rd_fx_ref(v, slot, &fx_names) {
                                        Some(n) => Visual::Name(n),
                                        None => Visual::None,
                                    },
                                    ElemType::Sound => match v.ptr(slot).and_then(|p| v.cstr(p)).filter(|s| !s.is_empty()) {
                                        Some(n) => Visual::Name(n),
                                        None => Visual::None,
                                    },
                                    ElemType::OmniLight | ElemType::SpotLight => Visual::None,
                                    _ => {
                                        if let Some(mid) = v.asset_id_at_slot(slot) {
                                            if let Some((mname, textures, state)) = mats_by_id.get(&mid) {
                                                return Visual::Material {
                                                    name: mname.clone(),
                                                    textures: textures.clone(),
                                                    state: *state,
                                                };
                                            }
                                        }
                                        if let Some(mp) = v.ptr(slot).filter(|&p| p != 0) {
                                            if let Some(mname) = v.ptr(mp).and_then(|np| v.cstr(np)) {
                                                let clean = mname.trim_start_matches(',').to_string();
                                                let (textures, state) = mats.get(&clean).cloned().unwrap_or_default();
                                                return Visual::Material { name: clean, textures, state };
                                            }
                                        }
                                        Visual::None
                                    }
                                }
                            };
                            if elem_type == ElemType::Decal {
                                if let Some(arr) = v.ptr(vis_slot).filter(|&p| p != 0) {
                                    for k in 0..vis_count_def.min(64) {
                                        let slot = arr + k * mark_stride;
                                        let vis0 = read_visual_slot(slot);
                                        if matches!(vis0, Visual::None) {
                                            visuals.push(read_visual_slot(slot + psz));
                                        } else {
                                            visuals.push(vis0);
                                        }
                                    }
                                }
                            } else if vis_count_def > 1 {
                                if let Some(arr) = v.ptr(vis_slot).filter(|&p| p != 0) {
                                    for k in 0..vis_count_def.min(64) {
                                        visuals.push(read_visual_slot(arr + k * psz));
                                    }
                                }
                            } else if vis_count_def == 1 {
                                visuals.push(read_visual_slot(vis_slot));
                            }
                        }

                        let ext_ptr = fm("extended")
                            .or_else(|| fm("trailDef"))
                            .and_then(|o| v.ptr(e + o))
                            .unwrap_or(0);
                        let trail = (elem_type == ElemType::Trail && ext_ptr != 0).then(|| {
                            let inv_split_dist = v
                                .member("FxTrailDef", "invSplitDist")
                                .and_then(|o| v.f32(ext_ptr + o))
                                .unwrap_or_else(|| {
                                    let sd = v.member("FxTrailDef", "splitDist").and_then(|o| v.f32(ext_ptr + o)).unwrap_or(0.0);
                                    if sd > 0.0 { 1.0 / sd } else { 0.0 }
                                });
                            let vcnt = v.member("FxTrailDef", "vertCount").and_then(|o| v.u32(ext_ptr + o)).unwrap_or(0).min(256);
                            let vptr = v.member("FxTrailDef", "verts").and_then(|o| v.ptr(ext_ptr + o)).unwrap_or(0);
                            let verts = if vptr != 0 {
                                (0..vcnt)
                                    .map(|k| {
                                        let o = vptr + k * 20;
                                        [v.f32(o).unwrap_or(0.0), v.f32(o + 4).unwrap_or(0.0), v.f32(o + 16).unwrap_or(0.0)]
                                    })
                                    .collect()
                            } else {
                                Vec::new()
                            };
                            let icnt = v.member("FxTrailDef", "indCount").and_then(|o| v.u32(ext_ptr + o)).unwrap_or(0).min(1024);
                            let iptr = v.member("FxTrailDef", "inds").and_then(|o| v.ptr(ext_ptr + o)).unwrap_or(0);
                            let indices = if iptr != 0 {
                                (0..icnt).filter_map(|k| v.u16(iptr + k * 2)).collect()
                            } else {
                                Vec::new()
                            };
                            Trail {
                                scroll_time_msec: v.member("FxTrailDef", "scrollTimeMsec").and_then(|o| v.u32(ext_ptr + o)).unwrap_or(0) as i32,
                                repeat_dist: v.member("FxTrailDef", "repeatDist").and_then(|o| v.u32(ext_ptr + o)).unwrap_or(0) as i32,
                                inv_split_dist,
                                inv_split_arc_dist: v.member("FxTrailDef", "invSplitArcDist").and_then(|o| v.f32(ext_ptr + o)).unwrap_or(0.0),
                                inv_split_time: v.member("FxTrailDef", "invSplitTime").and_then(|o| v.f32(ext_ptr + o)).unwrap_or(0.0),
                                verts,
                                indices,
                            }
                        });
                        let fountain = (elem_type == ElemType::SparkFountain && ext_ptr != 0).then(|| Fountain {
                            gravity: v.f32(ext_ptr).unwrap_or(0.0),
                            bounce_frac: v.f32(ext_ptr + 4).unwrap_or(0.0),
                            bounce_rand: v.f32(ext_ptr + 8).unwrap_or(0.0),
                            spark_spacing: v.f32(ext_ptr + 12).unwrap_or(0.0),
                            spark_length: v.f32(ext_ptr + 16).unwrap_or(0.0),
                            spark_count: v.u32(ext_ptr + 20).unwrap_or(0) as i32,
                            loop_time: v.f32(ext_ptr + 24).unwrap_or(0.0),
                            vel_min: v.f32(ext_ptr + 28).unwrap_or(0.0),
                            vel_max: v.f32(ext_ptr + 32).unwrap_or(0.0),
                            vel_cone_frac: v.f32(ext_ptr + 36).unwrap_or(0.0),
                            rest_speed: v.f32(ext_ptr + 40).unwrap_or(0.0),
                            boost_time: v.f32(ext_ptr + 44).unwrap_or(0.0),
                            boost_factor: v.f32(ext_ptr + 48).unwrap_or(0.0),
                        });

                        let atlas_off = fm("atlas").unwrap_or(168);
                        let coll_bounds = if let Some(cb) = fm("collBounds") {
                            std::array::from_fn(|k| v.f32(e + cb + 4 * k as u32).unwrap_or(0.0))
                        } else if let (Some(cmin), Some(cmax)) = (fm("collMins"), fm("collMaxs")) {
                            [
                                v.f32(e + cmin).unwrap_or(0.0),
                                v.f32(e + cmin + 4).unwrap_or(0.0),
                                v.f32(e + cmin + 8).unwrap_or(0.0),
                                v.f32(e + cmax).unwrap_or(0.0),
                                v.f32(e + cmax + 4).unwrap_or(0.0),
                                v.f32(e + cmax + 8).unwrap_or(0.0),
                            ]
                        } else {
                            [0.0; 6]
                        };

                        let r3 = |name: &str| -> [Range; 3] {
                            let Some(o) = fm(name) else { return [Range::default(); 3] };
                            [rd_range(v, e + o), rd_range(v, e + o + 8), rd_range(v, e + o + 16)]
                        };
                        let r1 = |name: &str| fm(name).map(|o| rd_range(v, e + o)).unwrap_or_default();
                        let pair_i32 = |name: &str| -> [i32; 2] {
                            let Some(o) = fm(name) else { return [0, 0] };
                            [v.u32(e + o).unwrap_or(0) as i32, v.u32(e + o + 4).unwrap_or(0) as i32]
                        };

                        elems.push(Elem {
                            flags: raw_flags,
                            elem_type,
                            spawn: pair_i32("spawn"),
                            spawn_range: r1("spawnRange"),
                            fade_in: r1("fadeInRange"),
                            fade_out: r1("fadeOutRange"),
                            cull_radius: fm("spawnFrustumCullRadius").and_then(|o| v.f32(e + o)).unwrap_or(0.0),
                            delay_msec: pair_i32("spawnDelayMsec"),
                            life_msec: pair_i32("lifeSpanMsec"),
                            origin: r3("spawnOrigin"),
                            offset_radius: r1("spawnOffsetRadius"),
                            offset_height: r1("spawnOffsetHeight"),
                            angles: r3("spawnAngles"),
                            angular_velocity: r3("angularVelocity"),
                            initial_rotation: r1("initialRotation"),
                            gravity: r1("gravity"),
                            reflection: r1("reflectionFactor"),
                            atlas: Atlas {
                                behavior: v.u8(e + atlas_off).unwrap_or(0),
                                index: v.u8(e + atlas_off + 1).unwrap_or(0),
                                fps: v.u8(e + atlas_off + 2).unwrap_or(0),
                                loop_count: v.u8(e + atlas_off + 3).unwrap_or(0),
                                col_bits: v.u8(e + atlas_off + 4).unwrap_or(0),
                                row_bits: v.u8(e + atlas_off + 5).unwrap_or(0),
                                entry_count: v.u16(e + atlas_off + 6).unwrap_or(0) as i16,
                            },
                            vel,
                            vis,
                            visuals,
                            coll_bounds,
                            on_impact: fm("effectOnImpact").and_then(|o| rd_fx_ref(v, e + o, &fx_names)),
                            on_death: fm("effectOnDeath").and_then(|o| rd_fx_ref(v, e + o, &fx_names)),
                            emitted: fm("effectEmitted").and_then(|o| rd_fx_ref(v, e + o, &fx_names)),
                            emit_dist: r1("emitDist"),
                            emit_dist_variance: r1("emitDistVariance"),
                            trail,
                            fountain,
                            sort_order: fm("sortOrder").and_then(|o| v.u8(e + o)).unwrap_or(0),
                            lighting_frac: fm("lightingFrac").and_then(|o| v.u8(e + o)).unwrap_or(0),
                        });
                    }
                }

                effects.push(Effect {
                    name: clean_name,
                    flags,
                    total_size,
                    looping_life_msec,
                    looping,
                    one_shot,
                    emission,
                    elems,
                    zone: zone_name.clone(),
                });
            }
            _ => {}
        }
    };
    let _ = walk_with(game, &zone, Some(&mut hook));

    // Load any debris XModels referenced by ElemType::Model elements from the same zone.
    let wanted: std::collections::HashSet<String> = effects
        .iter()
        .flat_map(|e| e.elems.iter().filter(|el| el.elem_type == ElemType::Model).flat_map(|el| el.visuals.iter()))
        .filter_map(|v| if let Visual::Model(m) = v { Some(m.to_ascii_lowercase()) } else { None })
        .collect();
    let mut models: HashMap<String, Arc<LoadedModel>> = HashMap::new();
    if !wanted.is_empty() {
        let extracted: Vec<crate::zone::iw_assets::ExtractedModel> = if game == Game::T6 {
            let (tm, _) = crate::zone::t6_models::read_models(&zone);
            tm.models.iter().map(|m| crate::zone::t6_models::to_extracted_model(m, &zone_name)).collect()
        } else {
            crate::zone::iw_assets::read_zone_image(game, &zone, &zone_name).models
        };
        for m in extracted {
            let key = m.name.trim_start_matches(',').to_ascii_lowercase();
            if wanted.contains(&key) && !models.contains_key(&key) {
                let (model, textures, states) = m.to_viewer_model(0);
                if !model.surfaces.is_empty() {
                    models.insert(key, Arc::new(LoadedModel { model, textures, states }));
                }
            }
        }
    }

    Ok((effects, mats, models))
}

/// The effects of one CoDOL zone (1.1.1.13, QA 3.3.3.3, 3.19) and the materials it loads.
pub fn read_zone(path: &Path, key: &fastfile::ArchiveKey) -> Result<(Vec<Effect>, MaterialTable, HashMap<String, Arc<LoadedModel>>)> {
    let peek = fastfile::peek(path)?;
    if !matches!(peek.version, fastfile::VERSION_C1 | fastfile::VERSION_QA | fastfile::VERSION_319) {
        bail!("{}: effects are read from Call of Duty Online zones only", path.display());
    }
    let zone = Zone::open_shared(path, key)?;
    let mut r = Replay::new(&zone).map_err(|f| anyhow::anyhow!("the walker stops in the zone prefix: {} at {}", f.what, f.at))?;
    let mut failed = 0;
    for i in 0..zone.assets.len() {
        if r.replay_asset(&zone, i).is_err() {
            failed += 1;
        }
    }
    if failed > 0 {
        crate::log::log(format!("effects: {failed} assets of {} did not read", path.display()));
    }
    let mats = material_table(&r.rec);
    let zone_name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let effects: Vec<Effect> = r.rec.effects.iter().filter_map(|f| effect_of(&zone.data, f, true, &mats, &zone_name)).collect();
    let wanted = effects
        .iter()
        .flat_map(|e| e.elems.iter().filter(|el| el.elem_type == ElemType::Model).flat_map(|el| el.visuals.iter()))
        .filter_map(|v| if let Visual::Model(m) = v { Some(m.to_ascii_lowercase()) } else { None })
        .collect();
    let models = zone_models(&zone, &r.rec, &mats, &wanted);
    Ok((effects, mats, models))
}

/// Effects by name (lower case) across the zones read so far, and every material those zones load.
#[derive(Default, Clone)]
pub struct Library {
    pub effects: HashMap<String, Arc<Effect>>,
    pub materials: MaterialTable,
    /// Models effects place whose geometry the zones hold, by name (lower case).
    pub models: HashMap<String, Arc<LoadedModel>>,
    pub zones: Vec<String>,
}

impl Library {
    /// Adds a zone's effects; an effect already present keeps its first definition unless that one is empty.
    pub fn add(&mut self, zone: &str, effects: Vec<Effect>, materials: MaterialTable, models: HashMap<String, Arc<LoadedModel>>) {
        for (k, v) in models {
            self.models.entry(k).or_insert(v);
        }
        // a zone may hold an empty stand-in for an effect another zone defines: a definition with elements wins
        for e in effects {
            let key = e.name.to_ascii_lowercase();
            match self.effects.get(&key) {
                Some(old) if !old.elems.is_empty() || e.elems.is_empty() => {}
                _ => {
                    self.effects.insert(key, Arc::new(e));
                }
            }
        }
        for (k, v) in materials {
            self.materials.entry(k).or_insert(v);
        }
        self.zones.push(zone.to_string());
    }

    pub fn get(&self, name: &str) -> Option<&Arc<Effect>> {
        self.effects.get(&name.trim_start_matches(',').to_ascii_lowercase())
    }

    /// Fills in the textures and blend state of materials an effect only names (loaded by another zone of the library).
    pub fn resolve_materials(&mut self) {
        let mats = &self.materials;
        for e in self.effects.values_mut() {
            if !e.elems.iter().flat_map(|el| &el.visuals).any(|v| matches!(v, Visual::Material { textures, .. } if textures.color.is_none())) {
                continue;
            }
            let e = Arc::make_mut(e);
            for v in e.elems.iter_mut().flat_map(|el| el.visuals.iter_mut()) {
                if let Visual::Material { name, textures, state } = v {
                    if textures.color.is_none() {
                        if let Some((t, s)) = mats.get(name.as_str()) {
                            *textures = t.clone();
                            *state = *s;
                        }
                    }
                }
            }
        }
    }

    /// The effect `name` and every effect it can start, directly or through others.
    pub fn family(&self, name: &str) -> Vec<Arc<Effect>> {
        let mut names = vec![name.to_ascii_lowercase()];
        let mut out = Vec::new();
        let mut i = 0;
        while i < names.len() && i < 256 {
            if let Some(e) = self.get(&names[i]) {
                for r in e.references() {
                    let r = r.trim_start_matches(',').to_ascii_lowercase();
                    if !names.contains(&r) {
                        names.push(r);
                    }
                }
                out.push(e.clone());
            }
            i += 1;
        }
        out
    }

    /// Every image the materials of `name` and the effects it starts draw (lower case).
    pub fn images_for(&self, name: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .family(name)
            .iter()
            .flat_map(|e| e.elems.iter().flat_map(|el| el.visuals.iter()))
            .filter_map(|v| if let Visual::Material { textures: SurfaceTextures { color: Some(c), .. }, .. } = v { Some(c.to_ascii_lowercase()) } else { None })
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Every model the elements of `name` and the effects it starts place (lower case).
    pub fn models_for(&self, name: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .family(name)
            .iter()
            .flat_map(|e| e.elems.iter().filter(|el| el.elem_type == ElemType::Model).flat_map(|el| el.visuals.iter()))
            .filter_map(|v| if let Visual::Model(m) = v { Some(m.to_ascii_lowercase()) } else { None })
            .collect();
        out.sort();
        out.dedup();
        out
    }

    pub fn read_zone(&mut self, path: &Path, key: &fastfile::ArchiveKey) -> Result<usize> {
        self.read_zone_any(path, Some(key))
    }

    pub fn read_zone_any(&mut self, path: &Path, key: Option<&fastfile::ArchiveKey>) -> Result<usize> {
        let (effects, mats, models) = read_zone_any(path, key).with_context(|| path.display().to_string())?;
        let n = effects.len();
        let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        self.add(&name, effects, mats, models);
        self.resolve_materials();
        Ok(n)
    }
}

#[cfg(test)]
mod schema_fx_tests {
    use super::*;

    #[test]
    fn real_iw3_and_iw4_zones_read_effects() {
        for p in [
            r"d:\Games\cod4_game_files\zone\english\common_mp.ff",
            r"d:\Games\mw2_game_files\zone\english\common_mp.ff",
        ] {
            let path = Path::new(p);
            if !path.is_file() {
                continue;
            }
            let (effects, mats, _models) = read_zone_any(path, None).expect(p);
            assert!(!effects.is_empty(), "{p}: no effects");
            assert!(effects.iter().any(|e| !e.elems.is_empty()), "{p}: all effects empty");
            assert!(!mats.is_empty(), "{p}: no materials");
        }
    }

    #[test]
    fn real_iw6_zone_reads_effects() {
        let path = Path::new(r"d:\Games\ghosts_game_files\zone\code_nvidia.ff");
        if !path.is_file() {
            return;
        }
        let (effects, mats, _models) = read_zone_any(path, None).expect("iw6 fx");
        eprintln!("IW6 FX OK: {} effects ({} non-empty), {} mats", effects.len(), effects.iter().filter(|e| !e.elems.is_empty()).count(), mats.len());
        assert!(!effects.is_empty(), "expected IW6 effects");
        assert!(effects.iter().any(|e| !e.elems.is_empty()), "expected non-empty IW6 effects");
        assert!(!mats.is_empty(), "expected IW6 FX materials");
    }

    #[test]
    fn real_iw7_zone_reads_effects() {
        let path = Path::new(r"d:\Games\iw_game_files\common_core_mp.ff");
        if !path.is_file() {
            return;
        }
        let (effects, mats, _models) = read_zone_any(path, None).expect("iw7 fx");
        eprintln!(
            "IW7 FX OK: {} effects ({} non-empty), {} mats",
            effects.len(),
            effects.iter().filter(|e| !e.elems.is_empty()).count(),
            mats.len()
        );
        assert!(!effects.is_empty(), "expected IW7 effects");
        assert!(effects.iter().any(|e| !e.elems.is_empty()), "expected non-empty IW7 effects");
        assert!(!mats.is_empty(), "expected IW7 FX materials");
    }
}
