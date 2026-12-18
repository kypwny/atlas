//! Static gameplay & spatial validation, clip classification, `target`/`targetname` wiring,
//! AI pathnode navigation graph with A* pathfinding, and non-destructive kinematic trigger previews.

use super::backend::PreSaveReport;
use super::mapsrc::{Brush, Entity, MapSource};
use crate::physics::CollisionWorld;
use glam::Vec3;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, VecDeque};

/// Standard Call of Duty player standing capsule dimensions (in game units).
pub const PLAYER_RADIUS: f32 = 15.0;
pub const PLAYER_HEIGHT: f32 = 70.0;
/// Eye height above feet for spawn sightline checks.
pub const PLAYER_EYE_HEIGHT: f32 = 60.0;
/// Typical CoD jump apex height (units) for reachability indicators.
pub const JUMP_HEIGHT: f32 = 40.0;
/// Typical CoD mantle ledge height (units).
pub const MANTLE_HEIGHT: f32 = 56.0;

/// High-level editor visibility/filter classification for a brush or entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VolumeKind {
    Solid,
    PlayerClip,
    BulletClip,
    AiClip,
    DeathTrigger,
    Trigger,
    Spawn,
    Pathnode,
    ScriptEntity,
    Other,
}

impl VolumeKind {
    pub fn label(self) -> &'static str {
        match self {
            VolumeKind::Solid => "Solid",
            VolumeKind::PlayerClip => "Player Clip",
            VolumeKind::BulletClip => "Bullet Clip",
            VolumeKind::AiClip => "AI Clip",
            VolumeKind::DeathTrigger => "Death Trigger",
            VolumeKind::Trigger => "Trigger",
            VolumeKind::Spawn => "Spawn",
            VolumeKind::Pathnode => "Pathnode",
            VolumeKind::ScriptEntity => "Script Entity",
            VolumeKind::Other => "Other",
        }
    }
}

/// Classifies a brush from its side material names.
pub fn classify_brush(brush: &Brush) -> VolumeKind {
    for side in &brush.sides {
        let m = side.material.to_ascii_lowercase();
        if m.contains("clip_player") || m.contains("playerclip") || m.contains("player_clip") {
            return VolumeKind::PlayerClip;
        }
        if m.contains("clip_missile") || m.contains("clip_bullet") || m.contains("bulletclip") || m.contains("weaponclip") {
            return VolumeKind::BulletClip;
        }
        if m.contains("clip_ai") || m.contains("aiclip") || m.contains("monsterclip") || m.contains("ai_clip") {
            return VolumeKind::AiClip;
        }
        if m.contains("trigger_hurt") || m.contains("death_trigger") || m.contains("trigger_kill") {
            return VolumeKind::DeathTrigger;
        }
        if m.contains("trigger") {
            return VolumeKind::Trigger;
        }
    }
    VolumeKind::Solid
}

/// Classifies an entity from its `classname`.
pub fn classify_entity(ent: &Entity) -> VolumeKind {
    let class = ent.get("classname").unwrap_or("").to_ascii_lowercase();
    if class.contains("spawn") && (class.contains("mp_") || class.contains("info_player")) {
        VolumeKind::Spawn
    } else if class.starts_with("node_") || class.contains("pathnode") {
        VolumeKind::Pathnode
    } else if class == "trigger_hurt" || class == "trigger_kill" || class.contains("death") {
        VolumeKind::DeathTrigger
    } else if class.starts_with("trigger_") {
        VolumeKind::Trigger
    } else if class.starts_with("script_") {
        VolumeKind::ScriptEntity
    } else {
        VolumeKind::Other
    }
}

/// Parses a space-separated `"x y z"` entity origin key.
pub fn parse_origin(ent: &Entity) -> Option<Vec3> {
    let raw = ent.get("origin")?;
    let mut it = raw.split_whitespace().filter_map(|s| s.parse::<f32>().ok());
    Some(Vec3::new(it.next()?, it.next()?, it.next()?))
}

/// Visibility toggles for volume/entity categories in the Map Editor viewport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeFilters {
    pub show_player_clip: bool,
    pub show_bullet_clip: bool,
    pub show_ai_clip: bool,
    pub show_death_trigger: bool,
    pub show_triggers: bool,
    pub show_spawns: bool,
    pub show_pathnodes: bool,
}

impl Default for VolumeFilters {
    fn default() -> Self {
        Self {
            show_player_clip: true,
            show_bullet_clip: true,
            show_ai_clip: true,
            show_death_trigger: true,
            show_triggers: true,
            show_spawns: true,
            show_pathnodes: true,
        }
    }
}

impl VolumeFilters {
    pub fn is_visible(&self, kind: VolumeKind) -> bool {
        match kind {
            VolumeKind::PlayerClip => self.show_player_clip,
            VolumeKind::BulletClip => self.show_bullet_clip,
            VolumeKind::AiClip => self.show_ai_clip,
            VolumeKind::DeathTrigger => self.show_death_trigger,
            VolumeKind::Trigger => self.show_triggers,
            VolumeKind::Spawn => self.show_spawns,
            VolumeKind::Pathnode => self.show_pathnodes,
            VolumeKind::Solid | VolumeKind::ScriptEntity | VolumeKind::Other => true,
        }
    }
}

/// Result of resolving `target` ↔ `targetname` wiring for a map.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TargetWiring {
    /// `targetname` → entity indices carrying that `targetname`.
    pub by_targetname: BTreeMap<String, Vec<usize>>,
    /// entity index → entity indices it targets via `target`.
    pub outgoing: BTreeMap<usize, Vec<usize>>,
    /// entity index → entity indices targeting it.
    pub incoming: BTreeMap<usize, Vec<usize>>,
    /// `(source_entity_index, missing_target_name)` pairs.
    pub dangling: Vec<(usize, String)>,
}

impl TargetWiring {
    pub fn build(entities: &[Entity]) -> Self {
        let mut by_targetname: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (i, e) in entities.iter().enumerate() {
            if let Some(tn) = e.get("targetname").map(str::trim).filter(|s| !s.is_empty()) {
                by_targetname.entry(tn.to_string()).or_default().push(i);
            }
        }
        let mut outgoing: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let mut incoming: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let mut dangling = Vec::new();
        for (i, e) in entities.iter().enumerate() {
            if let Some(t) = e.get("target").map(str::trim).filter(|s| !s.is_empty()) {
                if let Some(targets) = by_targetname.get(t) {
                    outgoing.entry(i).or_default().extend(targets.iter().copied());
                    for &dst in targets {
                        incoming.entry(dst).or_default().push(i);
                    }
                } else {
                    dangling.push((i, t.to_string()));
                }
            }
        }
        Self { by_targetname, outgoing, incoming, dangling }
    }

    /// Returns all entity indices directly connected to `entity_idx` (both outgoing and incoming).
    pub fn linked_to(&self, entity_idx: usize) -> Vec<usize> {
        let mut set = BTreeSet::new();
        if let Some(out) = self.outgoing.get(&entity_idx) {
            set.extend(out.iter().copied());
        }
        if let Some(inc) = self.incoming.get(&entity_idx) {
            set.extend(inc.iter().copied());
        }
        set.into_iter().collect()
    }
}

/// Reachability classification for a height delta between two adjacent nav/spawn points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reachability {
    Walkable,
    Jump,
    Mantle,
    Blocked,
}

pub fn classify_height_delta(dz: f32) -> Reachability {
    let adz = dz.abs();
    if adz <= 18.0 {
        Reachability::Walkable
    } else if adz <= JUMP_HEIGHT {
        Reachability::Jump
    } else if adz <= MANTLE_HEIGHT {
        Reachability::Mantle
    } else {
        Reachability::Blocked
    }
}

/// Runs static spatial & gameplay checks against `map` (and optional `CollisionWorld`).
pub fn validate_spatial(map: &MapSource, collision: Option<&CollisionWorld>) -> PreSaveReport {
    let mut report = PreSaveReport::default();

    // 1. target <-> targetname dangling links
    let wiring = TargetWiring::build(&map.entities);
    for (idx, missing) in &wiring.dangling {
        let class = map.entities[*idx].get("classname").unwrap_or("?");
        report.push_warn(
            "wiring",
            format!("entity #{idx} ({class}) targets missing targetname '{missing}'"),
        );
    }

    // 2. Spawn collection, capsule clearance, and opposing sightlines
    let mut allies_spawns = Vec::new();
    let mut axis_spawns = Vec::new();
    for (idx, ent) in map.entities.iter().enumerate() {
        if classify_entity(ent) != VolumeKind::Spawn {
            continue;
        }
        let Some(origin) = parse_origin(ent) else {
            report.push_warn("spawn", format!("spawn entity #{idx} is missing a valid origin"));
            continue;
        };
        if let Some(world) = collision {
            if world.capsule_blocked(origin, PLAYER_RADIUS, PLAYER_HEIGHT) {
                report.push_error(
                    "spawn",
                    format!(
                        "spawn #{idx} at ({:.0}, {:.0}, {:.0}) is blocked/embedded in collision geometry",
                        origin.x, origin.y, origin.z
                    ),
                );
            }
        }
        let class = ent.get("classname").unwrap_or("").to_ascii_lowercase();
        if class.contains("allies") {
            allies_spawns.push((idx, origin));
        } else if class.contains("axis") {
            axis_spawns.push((idx, origin));
        }
    }

    // Opposing spawn sightline / spawn-trap check (capped to avoid O(n^2) spikes on huge maps)
    if let Some(world) = collision {
        let mut checked = 0usize;
        for &(ai, a_pos) in allies_spawns.iter().take(24) {
            for &(bi, b_pos) in axis_spawns.iter().take(24) {
                let a_eye = a_pos + Vec3::new(0.0, 0.0, PLAYER_EYE_HEIGHT);
                let b_eye = b_pos + Vec3::new(0.0, 0.0, PLAYER_EYE_HEIGHT);
                let dist = a_eye.distance(b_eye);
                if dist < 1200.0 && world.cast_segment(a_eye, b_eye).is_none() {
                    report.push_warn(
                        "sightline",
                        format!("direct line-of-sight ({dist:.0} u) between allies spawn #{ai} and axis spawn #{bi}"),
                    );
                }
                checked += 1;
                if checked >= 256 {
                    break;
                }
            }
        }
    }

    // 3. AI pathnode island detection
    let graph = NavGraph::from_entities(&map.entities, 256.0);
    let islands = graph.connected_components();
    if islands.len() > 1 {
        report.push_warn(
            "pathnodes",
            format!("pathnode graph has {} disconnected islands ({} nodes total)", islands.len(), graph.nodes.len()),
        );
    }

    report
}

/// One node in the editor AI navigation graph.
#[derive(Clone, Debug, PartialEq)]
pub struct NavNode {
    pub entity_index: usize,
    pub classname: String,
    pub origin: Vec3,
    pub neighbors: Vec<(usize, f32)>,
}

/// Lightweight pathnode navigation graph with island detection and A* pathfinding.
#[derive(Clone, Debug, Default)]
pub struct NavGraph {
    pub nodes: Vec<NavNode>,
}

impl NavGraph {
    /// Builds a graph from `node_*` entities, linking explicit `target`↔`targetname`
    /// edges and optional proximity edges within `auto_link_radius` whose height delta
    /// is at most [`MANTLE_HEIGHT`].
    pub fn from_entities(entities: &[Entity], auto_link_radius: f32) -> Self {
        let mut nodes = Vec::new();
        let mut ent_to_node: BTreeMap<usize, usize> = BTreeMap::new();
        for (i, e) in entities.iter().enumerate() {
            if classify_entity(e) == VolumeKind::Pathnode {
                if let Some(origin) = parse_origin(e) {
                    let node_idx = nodes.len();
                    ent_to_node.insert(i, node_idx);
                    nodes.push(NavNode {
                        entity_index: i,
                        classname: e.get("classname").unwrap_or("node_pathnode").to_string(),
                        origin,
                        neighbors: Vec::new(),
                    });
                }
            }
        }

        // Explicit target wiring edges
        let wiring = TargetWiring::build(entities);
        for (&ent_i, &src_node) in &ent_to_node {
            if let Some(targets) = wiring.outgoing.get(&ent_i) {
                for &dst_ent in targets {
                    if let Some(&dst_node) = ent_to_node.get(&dst_ent) {
                        let d = nodes[src_node].origin.distance(nodes[dst_node].origin);
                        add_edge(&mut nodes, src_node, dst_node, d);
                    }
                }
            }
        }

        // Proximity links
        if auto_link_radius > 0.0 {
            let r2 = auto_link_radius * auto_link_radius;
            for i in 0..nodes.len() {
                for j in (i + 1)..nodes.len() {
                    let a = nodes[i].origin;
                    let b = nodes[j].origin;
                    if a.distance_squared(b) <= r2 && classify_height_delta(b.z - a.z) != Reachability::Blocked {
                        let d = a.distance(b);
                        add_edge(&mut nodes, i, j, d);
                    }
                }
            }
        }

        Self { nodes }
    }

    /// Returns connected components as lists of node indices.
    pub fn connected_components(&self) -> Vec<Vec<usize>> {
        let mut visited = vec![false; self.nodes.len()];
        let mut comps = Vec::new();
        for start in 0..self.nodes.len() {
            if visited[start] {
                continue;
            }
            let mut comp = Vec::new();
            let mut q = VecDeque::new();
            visited[start] = true;
            q.push_back(start);
            while let Some(u) = q.pop_front() {
                comp.push(u);
                for &(v, _) in &self.nodes[u].neighbors {
                    if !visited[v] {
                        visited[v] = true;
                        q.push_back(v);
                    }
                }
            }
            comps.push(comp);
        }
        comps
    }

    /// Runs A* shortest path between node indices `start` and `goal`.
    /// Returns `(node_path, total_distance)` or `None` if unreachable.
    pub fn a_star(&self, start: usize, goal: usize) -> Option<(Vec<usize>, f32)> {
        if start >= self.nodes.len() || goal >= self.nodes.len() {
            return None;
        }
        if start == goal {
            return Some((vec![start], 0.0));
        }

        #[derive(Copy, Clone, PartialEq)]
        struct State {
            cost: f32,
            node: usize,
        }
        impl Eq for State {}
        impl Ord for State {
            fn cmp(&self, other: &Self) -> Ordering {
                other.cost.total_cmp(&self.cost)
            }
        }
        impl PartialOrd for State {
            fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                Some(self.cmp(other))
            }
        }

        let goal_pos = self.nodes[goal].origin;
        let mut g_score = vec![f32::INFINITY; self.nodes.len()];
        let mut came_from: Vec<Option<usize>> = vec![None; self.nodes.len()];
        let mut heap = BinaryHeap::new();

        g_score[start] = 0.0;
        heap.push(State { cost: self.nodes[start].origin.distance(goal_pos), node: start });

        while let Some(State { node: u, .. }) = heap.pop() {
            if u == goal {
                let mut path = vec![goal];
                let mut cur = goal;
                while let Some(prev) = came_from[cur] {
                    path.push(prev);
                    cur = prev;
                }
                path.reverse();
                return Some((path, g_score[goal]));
            }
            for &(v, w) in &self.nodes[u].neighbors {
                let tentative = g_score[u] + w;
                if tentative < g_score[v] {
                    came_from[v] = Some(u);
                    g_score[v] = tentative;
                    let f = tentative + self.nodes[v].origin.distance(goal_pos);
                    heap.push(State { cost: f, node: v });
                }
            }
        }
        None
    }
}

fn add_edge(nodes: &mut [NavNode], a: usize, b: usize, dist: f32) {
    if !nodes[a].neighbors.iter().any(|(n, _)| *n == b) {
        nodes[a].neighbors.push((b, dist));
    }
    if !nodes[b].neighbors.iter().any(|(n, _)| *n == a) {
        nodes[b].neighbors.push((a, dist));
    }
}

/// Non-destructive kinematic preview for stepping a trigger (`trigger_use`, `trigger_multiple`, etc.)
/// and animating linked `script_brushmodel` / `script_model` targets without mutating `MapSource`.
#[derive(Clone, Debug)]
pub struct KinematicTarget {
    pub entity_index: usize,
    pub classname: String,
    pub base_origin: Vec3,
    pub offset: Vec3,
    pub rot_deg: Vec3,
}

#[derive(Clone, Debug, Default)]
pub struct TriggerPreview {
    pub trigger_index: Option<usize>,
    pub playing: bool,
    pub elapsed: f32,
    pub duration: f32,
    pub targets: Vec<KinematicTarget>,
    pub fired_sounds: Vec<String>,
    pub fired_fx: Vec<String>,
}

impl TriggerPreview {
    /// Initializes a preview from `trigger_index`, collecting linked targets via `target` ↔ `targetname`.
    pub fn start(map: &MapSource, trigger_index: usize) -> Self {
        let wiring = TargetWiring::build(&map.entities);
        let mut targets = Vec::new();
        let mut fired_sounds = Vec::new();
        let mut fired_fx = Vec::new();

        if let Some(trig) = map.entities.get(trigger_index) {
            if let Some(sfx) = trig.get("sound").or_else(|| trig.get("noise")) {
                fired_sounds.push(sfx.to_string());
            }
            if let Some(fx) = trig.get("fx").or_else(|| trig.get("script_fxid")) {
                fired_fx.push(fx.to_string());
            }
        }
        if let Some(out) = wiring.outgoing.get(&trigger_index) {
            for &dst in out {
                let ent = &map.entities[dst];
                let base_origin = parse_origin(ent).unwrap_or(Vec3::ZERO);
                if let Some(sfx) = ent.get("sound").or_else(|| ent.get("noise")) {
                    fired_sounds.push(sfx.to_string());
                }
                if let Some(fx) = ent.get("fx").or_else(|| ent.get("script_fxid")) {
                    fired_fx.push(fx.to_string());
                }
                let class = ent.get("classname").unwrap_or("").to_string();
                let is_mover = class.starts_with("script_brushmodel")
                    || class.starts_with("script_model")
                    || class.starts_with("func_");
                if is_mover {
                    targets.push(KinematicTarget {
                        entity_index: dst,
                        classname: class,
                        base_origin,
                        offset: Vec3::new(0.0, 0.0, 96.0),
                        rot_deg: Vec3::ZERO,
                    });
                }
            }
        }
        Self {
            trigger_index: Some(trigger_index),
            playing: true,
            elapsed: 0.0,
            duration: 1.5,
            targets,
            fired_sounds,
            fired_fx,
        }
    }

    /// Advances the preview clock (clamped to `[0, duration]`).
    pub fn step(&mut self, dt: f32) {
        if !self.playing || self.duration <= 0.0 {
            return;
        }
        self.elapsed = (self.elapsed + dt.max(0.0)).min(self.duration);
        if self.elapsed >= self.duration {
            self.playing = false;
        }
    }

    /// Resets the preview back to exact authored transforms (`elapsed = 0.0`).
    pub fn reset(&mut self) {
        self.elapsed = 0.0;
        self.playing = false;
    }

    /// Current smoothstep preview origin for `target`.
    pub fn current_origin(&self, target: &KinematicTarget) -> Vec3 {
        let t = if self.duration > 0.0 { (self.elapsed / self.duration).clamp(0.0, 1.0) } else { 0.0 };
        let s = t * t * (3.0 - 2.0 * t);
        target.base_origin + target.offset * s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zone::mapsrc::Side;

    fn ent(pairs: &[(&str, &str)]) -> Entity {
        Entity { keys: pairs.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect() }
    }

    #[test]
    fn classify_brush_detects_clips_and_triggers() {
        let mk = |mat: &str| Brush {
            sides: vec![Side { normal: [0.0, 0.0, 1.0], dist: 0.0, material: mat.into() }],
            contents: 1,
            id: 0,
        };
        assert_eq!(classify_brush(&mk("clip_player")), VolumeKind::PlayerClip);
        assert_eq!(classify_brush(&mk("clip_bullet")), VolumeKind::BulletClip);
        assert_eq!(classify_brush(&mk("clip_ai")), VolumeKind::AiClip);
        assert_eq!(classify_brush(&mk("trigger_hurt")), VolumeKind::DeathTrigger);
        assert_eq!(classify_brush(&mk("caulk")), VolumeKind::Solid);
    }

    #[test]
    fn target_wiring_resolves_links_and_flags_dangling() {
        let ents = vec![
            ent(&[("classname", "trigger_use"), ("target", "door1")]),
            ent(&[("classname", "script_brushmodel"), ("targetname", "door1")]),
            ent(&[("classname", "trigger_multiple"), ("target", "missing_ent")]),
        ];
        let wiring = TargetWiring::build(&ents);
        assert_eq!(wiring.linked_to(0), vec![1]);
        assert_eq!(wiring.linked_to(1), vec![0]);
        assert_eq!(wiring.dangling, vec![(2, "missing_ent".into())]);
    }

    #[test]
    fn nav_graph_detects_islands_and_finds_astar_path() {
        let ents = vec![
            ent(&[("classname", "node_pathnode"), ("origin", "0 0 0")]),
            ent(&[("classname", "node_pathnode"), ("origin", "100 0 0")]),
            ent(&[("classname", "node_pathnode"), ("origin", "200 0 0")]),
            // Isolated island
            ent(&[("classname", "node_pathnode"), ("origin", "2000 2000 0")]),
        ];
        let g = NavGraph::from_entities(&ents, 150.0);
        let comps = g.connected_components();
        assert_eq!(comps.len(), 2);

        let (path, dist) = g.a_star(0, 2).expect("path exists");
        assert_eq!(path, vec![0, 1, 2]);
        assert!((dist - 200.0).abs() < 1e-3);
        assert!(g.a_star(0, 3).is_none());
    }

    #[test]
    fn trigger_preview_steps_and_resets_without_mutating_map() {
        let mut map = MapSource::default();
        map.entities = vec![
            ent(&[("classname", "trigger_use"), ("target", "lift"), ("sound", "door_open")]),
            ent(&[("classname", "script_model"), ("targetname", "lift"), ("origin", "0 0 10")]),
        ];
        let mut pv = TriggerPreview::start(&map, 0);
        assert_eq!(pv.targets.len(), 1);
        assert_eq!(pv.fired_sounds, vec!["door_open"]);
        pv.step(1.5);
        let moved = pv.current_origin(&pv.targets[0]);
        assert!((moved.z - 106.0).abs() < 1e-3);
        pv.reset();
        let reset = pv.current_origin(&pv.targets[0]);
        assert!((reset.z - 10.0).abs() < 1e-3);
        // Authored entity untouched
        assert_eq!(map.entities[1].get("origin"), Some("0 0 10"));
    }
}
