//! A CoDOL (QA 3.3.3.3 / 3.19) map zone as editable map source: the collision brushes with the material of each side, the brush
//! entities' own brushes, the static models with their placement, and the entity text, written as a CoD4-Radiant style `.map`.
//!
//! Brushes are rebuilt the way the collision code reads them: six axial sides from the brush's bounds (`axialMaterialNum[2][3]`), then
//! `numsides` stored sides whose planes the zone keeps elsewhere. Render geometry (terrain, decals, patches) is not in a
//! collision brush, so this is the collision shell of the map, not its drawn world.

use super::addon;
use super::replay::{ClipRec, Replay};
use super::Zone;
use anyhow::{bail, Result};
use std::fmt::Write;

#[derive(Debug, Clone)]
pub struct Side {
    pub normal: [f64; 3],
    pub dist: f64,
    pub material: String,
}

#[derive(Debug, Clone)]
pub struct Brush {
    pub sides: Vec<Side>,
    pub contents: u32,
    /// The brush's number in the zone's brush array; [`NO_ID`] for a brush read from a `.map`.
    pub id: u32,
}

/// `Brush::id` of a brush that is not (yet) in a zone.
pub const NO_ID: u32 = u32::MAX;

#[derive(Debug, Clone)]
pub struct StaticModel {
    pub name: String,
    pub origin: [f64; 3],
    /// Rows of the placement: forward, left, up (unit vectors).
    pub axis: [[f64; 3]; 3],
    /// Pitch, yaw, roll as the `.map` shows them: from the axis when read from a zone, as typed when read from a `.map`. An
    /// axis that is not a plain rotation (mirrored, stretched) has no exact angles; comparing the angles tells whether the user turned it.
    pub angles: [f64; 3],
    pub scale: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Entity {
    pub keys: Vec<(String, String)>,
}

impl Entity {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.keys.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
}

/// Where a map's editable data sits in the zone image (stream offsets), kept so that edits can be written back in place.
#[derive(Debug, Clone, Default)]
pub struct Layout {
    /// Offset of the 76-byte draw record and index (in the zone's static model list) of each entry of `MapSource::models`.
    pub draw: Vec<(usize, usize)>,
    /// Offset of the 36-byte per-model records (bounds), indexed like the zone's static model list.
    pub insts: usize,
    /// Offset of the world's static model count word (the inst and draw array pointers follow at +80 and +92).
    pub static_count: usize,
    /// Per-cell arrays of 44-byte culling tree nodes (offset, count).
    pub cell_nodes: Vec<(usize, usize)>,
    /// Offset and count of the collision map's 76-byte static model records.
    pub clip_statics: (usize, usize),
    /// Offset of the collision map's static model count word (the record pointer is at +4).
    pub clip_statics_count: usize,
    /// Header offset, text offset and length (with the NUL) of the entity string; zero length when there is none.
    pub entity_text: (usize, usize, usize),
    /// Offset of the world header, and offset and count of the plane array (20-byte planes) the collision map's sides point into.
    pub world_header: usize,
    pub world_planes: (usize, usize),
}

#[derive(Debug, Default, Clone)]
pub struct MapSource {
    pub layout: Layout,
    pub name: String,
    pub entities: Vec<Entity>,
    /// The map's own brushes (entity 0, worldspawn).
    pub world: Vec<Brush>,
    /// Brushes of sub model i (`"model" "*i"`), as the collision map keeps them.
    pub submodels: Vec<(u32, Vec<Brush>)>,
    pub models: Vec<StaticModel>,
    pub report: Vec<String>,
    /// Whether the zone carries a collision map. False for a type-42 addon zone that has only entity text; such a zone is
    /// shown and edited in memory, but the writer refuses to emit it.
    pub collision: bool,
}

fn f32_at(d: &[u8], o: usize) -> f64 {
    f32::from_le_bytes(d[o..o + 4].try_into().unwrap()) as f64
}
fn u32_at(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}
fn u16_at(d: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(d[o..o + 2].try_into().unwrap())
}

/// Address -> stream offset, for pointer words that lead to earlier arrays.
pub struct Resolver {
    spans: Vec<(u32, usize, usize)>,
}

impl Resolver {
    pub fn new(mut spans: Vec<(u32, usize, usize)>) -> Resolver {
        spans.sort_by_key(|s| s.0);
        Resolver { spans }
    }
    pub fn offset(&self, ptr: u32) -> Option<usize> {
        let i = self.spans.partition_point(|s| s.0 <= ptr);
        let (address, off, len) = *self.spans.get(i.checked_sub(1)?)?;
        let delta = (ptr - address) as usize;
        (delta < len.max(1)).then_some(off + delta)
    }
    /// Address of the array that starts at stream offset `off`.
    fn address_of(&self, off: usize) -> Option<u32> {
        self.spans.iter().find(|s| s.1 == off).map(|s| s.0)
    }
}

fn brushes_of(zone: &Zone, c: &ClipRec, r: &Resolver, notes: &mut Vec<String>) -> Vec<Brush> {
    let d = &zone.data;
    let (b0, n) = c.brushes;
    let mut out = Vec::with_capacity(n);
    let sides_base = r.address_of(c.sides.0);
    let mut running = 0usize;
    let (mut bad_plane, mut bad_range) = (0usize, 0usize);
    for i in 0..n {
        let b = b0 + 36 * i;
        let numsides = u16_at(d, b) as usize;
        let mut sides = Vec::with_capacity(numsides + 6);
        let material = |num: i32| -> String {
            usize::try_from(num).ok().and_then(|k| c.material_names.get(k)).cloned().flatten().unwrap_or_else(|| "caulk".to_string())
        };
        if c.bounds != 0 {
            let bo = c.bounds + 24 * i;
            let mid = [f32_at(d, bo), f32_at(d, bo + 4), f32_at(d, bo + 8)];
            let half = [f32_at(d, bo + 12), f32_at(d, bo + 16), f32_at(d, bo + 20)];
            for axis in 0..3 {
                for (side, sign) in [(0usize, -1.0f64), (1, 1.0)] {
                    let num = u16_at(d, b + 12 + 2 * (side * 3 + axis)) as i16 as i32;
                    let mut normal = [0.0; 3];
                    normal[axis] = sign;
                    let dist = if sign > 0.0 { mid[axis] + half[axis] } else { -(mid[axis] - half[axis]) };
                    sides.push(Side { normal, dist, material: material(num) });
                }
            }
        }
        // the stored sides are consecutive in the sides array
        let first = match (sides_base, u32_at(d, b + 4)) {
            (Some(base), p) if p >= base && ((p - base) % 8 == 0) => ((p - base) / 8) as usize,
            _ => running,
        };
        running += numsides;
        for k in 0..numsides {
            let idx = first + k;
            if idx >= c.sides.1 {
                bad_range += 1;
                continue;
            }
            let s = c.sides.0 + 8 * idx;
            let ptr = u32_at(d, s);
            // a side that carries its plane has -1 here; the planes of such sides follow the sides array, in side order
            let inline = (ptr == u32::MAX).then(|| c.sides.0 + 8 * c.sides.1 + 20 * (0..idx).filter(|&q| u32_at(d, c.sides.0 + 8 * q) == u32::MAX).count());
            let Some(po) = inline.or_else(|| r.offset(ptr)) else {
                bad_plane += 1;
                continue;
            };
            if po + 16 > d.len() {
                bad_plane += 1;
                continue;
            }
            let normal = [f32_at(d, po), f32_at(d, po + 4), f32_at(d, po + 8)];
            sides.push(Side { normal, dist: f32_at(d, po + 12), material: material(u16_at(d, s + 4) as i16 as i32) });
        }
        let contents = if c.contents != 0 { u32_at(d, c.contents + 4 * i) } else { 0 };
        out.push(Brush { sides, contents, id: i as u32 });
    }
    if bad_plane + bad_range > 0 {
        notes.push(format!("collision info {}: {bad_plane} side planes unresolved, {bad_range} sides out of range", c.tag));
    }
    out
}

/// The brush indices a leaf-brush tree reaches from node `start`: a node with a positive count lists brushes, any other one has
/// two children at `node + childOffset[k]`.
fn tree_brushes(zone: &Zone, c: &ClipRec, r: &Resolver, start: usize) -> Vec<usize> {
    let d = &zone.data;
    let (n0, count) = c.lb_nodes;
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![start];
    while let Some(i) = stack.pop() {
        if i >= count || !seen.insert(i) {
            continue;
        }
        let o = n0 + 20 * i;
        let leaves = u16_at(d, o + 2) as i16;
        if leaves > 0 {
            let ptr = u32_at(d, o + 8);
            let at = if ptr == u32::MAX { c.lb_inline.get(i).copied().filter(|&a| a != 0) } else { r.offset(ptr) };
            if let Some(at) = at {
                for k in 0..leaves as usize {
                    if at + 2 * k + 2 <= d.len() {
                        out.push(u16_at(d, at + 2 * k) as usize);
                    }
                }
            }
        } else {
            // a negative count: the brushes that straddle this node's plane are the leaf at the next node
            if leaves < 0 {
                stack.push(i + 1);
            }
            for k in 0..2 {
                stack.push(i + u16_at(d, o + 16 + 2 * k) as usize);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// The three points of a plane line, then the material: `( x y z ) ( x y z ) ( x y z ) material ...`.
fn parse_plane_line(line: &str) -> Option<Side> {
    let mut nums = Vec::new();
    let mut rest = line;
    for _ in 0..3 {
        let open = rest.find('(')?;
        let close = rest.find(')')?;
        let t: Vec<f64> = rest[open + 1..close].split_whitespace().map(|x| x.parse().ok()).collect::<Option<_>>()?;
        if t.len() != 3 {
            return None;
        }
        nums.push([t[0], t[1], t[2]]);
        rest = &rest[close + 1..];
    }
    let material = rest.split_whitespace().next()?.to_string();
    // Radiant reads the points as: the outward normal is (p0 - p1) x (p2 - p1)
    let n = norm(cross(sub3(nums[0], nums[1]), sub3(nums[2], nums[1])));
    let dist = n[0] * nums[1][0] + n[1] * nums[1][1] + n[2] * nums[1][2];
    Some(Side { normal: n, dist, material })
}

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// The two quoted strings of a key line.
fn parse_key_line(line: &str) -> Option<(String, String)> {
    let mut parts = line.split('"');
    parts.next()?;
    let key = parts.next()?.to_string();
    parts.next()?;
    let value = parts.next()?.to_string();
    Some((key, value))
}

/// Reads a `.map` as [`to_map`] writes it (and as Radiant saves it): entities with their keys and brushes. Entity 0 is the world;
/// an entity with `"model" "*N"` owns the brushes of brush model N; a `misc_model` that carries `"atlas_static"` is static model
/// number N (its `origin`, `angles` and `modelscale` are the placement) and is not an entity of the game's entity text.
pub fn parse_map(text: &str) -> Result<MapSource> {
    let mut out = MapSource::default();
    let mut depth = 0usize;
    let mut cur: Option<Entity> = None;
    let mut brush: Vec<Side> = Vec::new();
    let mut brushes: Vec<Brush> = Vec::new();
    let mut statics: Vec<(usize, StaticModel)> = Vec::new();
    let mut world_done = false;
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        match line {
            "{" => {
                depth += 1;
                match depth {
                    1 => {
                        cur = Some(Entity::default());
                        brushes.clear();
                    }
                    2 => brush.clear(),
                    _ => bail!("line {}: braces nested too deep", n + 1),
                }
            }
            "}" => {
                match depth {
                    2 => {
                        let contents = 1;
                        brushes.push(Brush { sides: std::mem::take(&mut brush), contents, id: NO_ID });
                    }
                    1 => {
                        let e = cur.take().ok_or_else(|| anyhow::anyhow!("line {}: stray }}", n + 1))?;
                        if !world_done {
                            world_done = true;
                            out.world = std::mem::take(&mut brushes);
                            out.entities.push(e);
                        } else if let Some(idx) = e.get("atlas_static").and_then(|v| v.parse::<usize>().ok()) {
                            let f = |k: &str, d: f64| e.get(k).and_then(|v| v.parse::<f64>().ok()).unwrap_or(d);
                            let triple = |k: &str| -> [f64; 3] {
                                let mut it = e.get(k).unwrap_or("0 0 0").split_whitespace().map(|t| t.parse::<f64>().unwrap_or(0.0));
                                [it.next().unwrap_or(0.0), it.next().unwrap_or(0.0), it.next().unwrap_or(0.0)]
                            };
                            let angles = triple("angles");
                            statics.push((idx, StaticModel { name: e.get("model").unwrap_or("").to_string(), origin: triple("origin"), axis: angles_to_axis(&angles), angles, scale: f("modelscale", 1.0) }));
                        } else {
                            if let Some(i) = e.get("model").and_then(|v| v.strip_prefix('*')).and_then(|v| v.parse::<u32>().ok()) {
                                if !brushes.is_empty() {
                                    out.submodels.push((i, std::mem::take(&mut brushes)));
                                }
                            }
                            out.entities.push(e);
                        }
                    }
                    _ => bail!("line {}: stray }}", n + 1),
                }
                depth -= 1;
            }
            _ if depth == 1 && line.starts_with('"') => {
                let (k, v) = parse_key_line(line).ok_or_else(|| anyhow::anyhow!("line {}: bad key line", n + 1))?;
                if let Some(e) = cur.as_mut() {
                    e.keys.push((k, v));
                }
            }
            _ if depth == 2 && line.starts_with('(') => {
                brush.push(parse_plane_line(line).ok_or_else(|| anyhow::anyhow!("line {}: bad plane line", n + 1))?);
            }
            _ if depth == 2 && (line.starts_with("patchDef") || line.starts_with("curve") || line.starts_with("mesh")) => {
                bail!("line {}: patches are not supported", n + 1);
            }
            _ => {}
        }
    }
    if depth != 0 {
        bail!("the map ends inside a block");
    }
    statics.sort_by_key(|(i, _)| *i);
    for (want, (got, _)) in statics.iter().enumerate() {
        if *got != want {
            bail!("static model {want} is missing from the map (deleting static models is not supported yet)");
        }
    }
    out.models = statics.into_iter().map(|(_, m)| m).collect();
    Ok(out)
}

/// Parses the entity text of a map: `{ "key" "value" ... }` blocks.
pub fn parse_entities(text: &str) -> Vec<Entity> {
    let mut ents = Vec::new();
    let mut cur: Option<Entity> = None;
    let mut it = text.chars().peekable();
    let mut pending_key: Option<String> = None;
    while let Some(ch) = it.next() {
        match ch {
            '{' => {
                cur = Some(Entity::default());
                pending_key = None;
            }
            '}' => {
                if let Some(e) = cur.take() {
                    ents.push(e);
                }
            }
            '"' => {
                let mut s = String::new();
                for c in it.by_ref() {
                    if c == '"' {
                        break;
                    }
                    s.push(c);
                }
                match pending_key.take() {
                    None => pending_key = Some(s),
                    Some(k) => {
                        if let Some(e) = cur.as_mut() {
                            e.keys.push((k, s));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    ents
}

pub fn read(zone: &Zone, name: &str) -> Result<MapSource> {
    let mut r = Replay::new(zone).map_err(|f| anyhow::anyhow!("the walker stops in the zone prefix: {} at {}", f.what, f.at))?;
    r.record_addresses(true);
    for i in 0..zone.assets.len() {
        let _ = r.replay_asset(zone, i);
    }
    if r.rec.clips.is_empty() {
        // Co-op zones ship no collision map at all: one type-42 addon record carries the entity text. Show its entities and
        // answer `collision == false` so the editor stays read-only for them.
        let mut out = MapSource { name: name.to_string(), ..Default::default() };
        let mut best: Option<String> = None;
        for asset in &zone.assets {
            if asset.asset_type != addon::TYPE {
                continue;
            }
            let Some(bytes) = zone.data.get(asset.start..asset.start + asset.extent) else { continue };
            match addon::read(bytes) {
                Ok(rec) => {
                    out.report.push(format!(
                        "type 42 addon map ents at {}: name {}, {} models, {} hulls, {} slabs, {} entity chars",
                        asset.start,
                        rec.name.as_deref().unwrap_or("<pooled>"),
                        rec.models,
                        rec.hulls,
                        rec.slabs,
                        rec.text.len()
                    ));
                    if rec.text.contains("\"classname\"") && best.as_ref().map_or(true, |b| rec.text.len() > b.len()) {
                        best = Some(rec.text);
                    }
                }
                Err(e) => out.report.push(format!("type 42 asset at {} does not parse: {e:#}", asset.start)),
            }
        }
        let Some(text) = best else {
            bail!("this zone has no collision map and no readable type-42 addon map-entities record");
        };
        out.entities = parse_entities(&text);
        return Ok(out);
    }
    let resolver = Resolver::new(std::mem::take(&mut r.rec.addrs));
    let mut out = MapSource { name: name.to_string(), collision: true, ..Default::default() };

    if let Some(c) = r.rec.clips.iter().find(|c| c.tag == 0) {
        let all = brushes_of(zone, c, &resolver, &mut out.report);
        // brush model N owns the brushes its leaf-brush tree reaches; the rest is the world
        let (c0, n) = r.rec.cmodels;
        let mut owned = std::collections::HashSet::new();
        let mut models: Vec<(u32, Vec<usize>)> = Vec::new();
        for i in 1..n {
            let node = u32_at(&zone.data, c0 + 72 * i + 68) as usize;
            let list = tree_brushes(zone, c, &resolver, node);
            owned.extend(list.iter().copied());
            models.push((i as u32, list));
        }
        for (i, list) in models {
            out.submodels.push((i, list.iter().filter_map(|&b| all.get(b).cloned()).collect()));
        }
        out.world = all.into_iter().enumerate().filter(|(i, _)| !owned.contains(i)).map(|(_, b)| b).collect();
        out.report.push(format!("{} sub models own {} brushes", out.submodels.len(), owned.len()));
    }

    if let Some(w) = r.rec.world.as_ref() {
        let d = &zone.data;
        out.layout.insts = w.static_insts;
        out.layout.static_count = w.static_count;
        out.layout.cell_nodes = w.cell_nodes.clone();
        out.layout.world_header = w.header;
        out.layout.world_planes = w.planes;
        for (index, (at, model)) in w.static_models.iter().enumerate() {
            let Some(model) = model else { continue };
            out.layout.draw.push((*at, index));
            let f = |i: usize| f32_at(d, at + 4 * i);
            let axis = [[f(3), f(4), f(5)], [f(6), f(7), f(8)], [f(9), f(10), f(11)]];
            out.models.push(StaticModel { name: model.clone(), origin: [f(0), f(1), f(2)], axis, angles: axis_to_angles(&axis), scale: f(12) });
        }
    }

    let d = &zone.data;
    let mut best: Option<String> = None;
    out.layout.clip_statics = r.rec.clip_statics;
    out.layout.clip_statics_count = r.rec.clips.iter().find(|c| c.tag == 0).map_or(0, |c| c.header + 76);
    for &(hdr, at, n) in &r.rec.map_ents {
        if n == 0 || at + n > d.len() {
            continue;
        }
        let text = String::from_utf8_lossy(&d[at..at + n - 1]).into_owned();
        if best.as_ref().map_or(true, |b| text.len() > b.len()) && text.contains("\"classname\"") {
            best = Some(text);
            out.layout.entity_text = (hdr, at, n);
        }
    }
    if let Some(t) = best {
        out.entities = parse_entities(&t);
    } else {
        out.report.push("no entity string in the zone".to_string());
    }
    Ok(out)
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: [f64; 3]) -> [f64; 3] {
    let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    if l == 0.0 { a } else { [a[0] / l, a[1] / l, a[2] / l] }
}

/// Three points of the plane `n . x = d`, in the order Radiant reads them: `(p0 - p1) x (p2 - p1)` is the outward normal.
fn plane_points(n: [f64; 3], d: f64) -> [[f64; 3]; 3] {
    let n = norm(n);
    let helper = if n[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
    let u = norm(cross(helper, n));
    let v = cross(n, u);
    // u x v = n
    let c = [n[0] * d, n[1] * d, n[2] * d];
    let s = 64.0;
    [
        [c[0] + u[0] * s, c[1] + u[1] * s, c[2] + u[2] * s],
        c,
        [c[0] + v[0] * s, c[1] + v[1] * s, c[2] + v[2] * s],
    ]
}

fn num(v: f64) -> String {
    let r = (v * 1000.0).round() / 1000.0;
    if r == 0.0 { "0".to_string() } else { format!("{r}") }
}

fn write_brush(out: &mut String, index: usize, b: &Brush) {
    let _ = writeln!(out, "// brush {index}");
    out.push_str("{\n");
    for s in &b.sides {
        let p = plane_points(s.normal, s.dist);
        let mut line = String::new();
        for pt in p {
            let _ = write!(line, "( {} {} {} ) ", num(pt[0]), num(pt[1]), num(pt[2]));
        }
        let _ = writeln!(out, "{line}{} 128 128 0 0 0 0 lightmap_gray 16384 16384 0 0 0 0", s.material);
    }
    out.push_str("}\n");
}

/// Angles (pitch, yaw, roll) of a placement whose rows are forward, left and up.
pub fn axis_to_angles(axis: &[[f64; 3]; 3]) -> [f64; 3] {
    let f = axis[0];
    let (pitch, yaw) = if f[0] == 0.0 && f[1] == 0.0 {
        (if f[2] > 0.0 { 270.0 } else { 90.0 }, 0.0)
    } else {
        ((-f[2]).atan2((f[0] * f[0] + f[1] * f[1]).sqrt()).to_degrees(), f[1].atan2(f[0]).to_degrees())
    };
    let (sp, cp) = pitch.to_radians().sin_cos();
    let (sy, cy) = yaw.to_radians().sin_cos();
    let _ = cp;
    let right0 = [sy, -cy, 0.0];
    let up0 = [sp * cy, sp * sy, cp];
    let right = [-axis[1][0], -axis[1][1], -axis[1][2]];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let roll = (-dot(right, up0)).atan2(dot(right, right0)).to_degrees();
    let wrap = |a: f64| {
        let a = a % 360.0;
        if a < 0.0 { a + 360.0 } else { a }
    };
    [wrap(pitch), wrap(yaw), wrap(roll)]
}

/// The engine's `AnglesToAxis` (pitch, yaw, roll in degrees): rows forward, left, up. The inverse of [`axis_to_angles`]; a
/// static model's placement in the zone is this matrix (`GfxPackedPlacement`: origin, axis, scale).
pub fn angles_to_axis(angles: &[f64; 3]) -> [[f64; 3]; 3] {
    let (sp, cp) = angles[0].to_radians().sin_cos();
    let (sy, cy) = angles[1].to_radians().sin_cos();
    let (sr, cr) = angles[2].to_radians().sin_cos();
    [
        [cp * cy, cp * sy, -sp],
        [sr * sp * cy - sy * cr, sr * sp * sy + cr * cy, sr * cp],
        [cr * sp * cy + sr * sy, cr * sp * sy - sr * cy, cr * cp],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn angles_and_axis_are_inverse() {
        for angles in [[0.0, 0.0, 0.0], [0.0, 90.0, 0.0], [10.0, 200.0, 0.0], [350.0, 45.0, 30.0], [20.0, 300.0, 340.0], [90.0, 0.0, 0.0], [270.0, 0.0, 0.0]] {
            let axis = angles_to_axis(&angles);
            let back = angles_to_axis(&axis_to_angles(&axis));
            for r in 0..3 {
                for c in 0..3 {
                    assert!((axis[r][c] - back[r][c]).abs() < 1e-9, "{angles:?}: {axis:?} vs {back:?}");
                }
            }
        }
        // yaw 90: forward points along +y, left along -x
        let a = angles_to_axis(&[0.0, 90.0, 0.0]);
        assert!((a[0][1] - 1.0).abs() < 1e-12 && (a[1][0] + 1.0).abs() < 1e-12 && (a[2][2] - 1.0).abs() < 1e-12);
    }

    use crate::zone::fastfile;

    /// A minimal CoDOL image whose directory is present and whose eight blocks have room for the walk.
    fn image(assets: &[(u32, Vec<u8>)]) -> Zone {
        let head = 0x38usize;
        let table = head + 16 * assets.len();
        let stream: usize = assets.iter().map(|(_, b)| b.len()).sum();
        let size = table + stream;
        let mut data = vec![0u8; size];
        data[0..4].copy_from_slice(&((size - 0x28) as u32).to_le_bytes());
        for i in 0..8 {
            data[8 + 4 * i..12 + 4 * i].copy_from_slice(&0x10000u32.to_le_bytes());
        }
        data[0x30..0x34].copy_from_slice(&(assets.len() as u32).to_le_bytes());
        data[44..48].copy_from_slice(&1u32.to_le_bytes());
        data[52..56].copy_from_slice(&1u32.to_le_bytes());
        let mut offset = (table - 0x28) as u32;
        for (i, (ty, bytes)) in assets.iter().enumerate() {
            let e = head + 16 * i;
            data[e..e + 4].copy_from_slice(&ty.to_le_bytes());
            data[e + 4..e + 8].copy_from_slice(&offset.to_le_bytes());
            data[e + 8..e + 12].copy_from_slice(&u32::MAX.to_le_bytes());
            data[e + 12..e + 16].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
            offset += bytes.len() as u32;
        }
        let mut at = table;
        for (_, bytes) in assets {
            data[at..at + bytes.len()].copy_from_slice(bytes);
            at += bytes.len();
        }
        Zone::from_image(fastfile::VERSION_319, data).unwrap()
    }

    /// A 36-byte addon record with an inline name and entity text.
    fn addon_asset(text: &str) -> Vec<u8> {
        let mut b = vec![0u8; 36];
        b[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        b[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        b[8..12].copy_from_slice(&((text.len() + 1) as u32).to_le_bytes());
        b.extend_from_slice(b"so_coop\0");
        b.extend_from_slice(text.as_bytes());
        b.push(0);
        b
    }

    #[test]
    fn a_zone_with_only_an_addon_record_lists_its_entities_and_cannot_be_written() {
        let text = "{\n\"classname\" \"worldspawn\"\n}\n{\n\"classname\" \"script_origin\"\n\"origin\" \"1 2 3\"\n}\n";
        let zone = image(&[(addon::TYPE, addon_asset(text))]);
        let m = read(&zone, "so_coop").unwrap();
        assert!(!m.collision);
        assert!(m.world.is_empty() && m.models.is_empty());
        assert_eq!(m.entities.len(), 2);
        assert_eq!(m.entities[1].get("origin"), Some("1 2 3"));
        assert!(m.report.iter().any(|r| r.contains("type 42 addon map ents")));
        let err = crate::zone::mapwrite::plan(&zone, &m, &m).unwrap_err();
        assert!(err.to_string().contains("type-42"), "{err:#}");
        // the marker layers are what selection and hover address, so an addon zone's entities must appear there
        let layers = crate::zone::mapscene::layers(&m, &crate::theme::MarkerColors::default());
        assert!(layers.iter().any(|l| l.name.starts_with("entities") && l.parts.iter().any(|p| matches!(p.object, crate::zone::mapscene::Object::Entity(_)))));
    }

    #[test]
    fn a_zone_without_collision_or_a_readable_addon_still_fails_cleanly() {
        let zone = image(&[(4, vec![0u8; 8])]);
        let err = read(&zone, "empty").unwrap_err();
        assert!(err.to_string().contains("no collision map"), "{err:#}");
    }
}

pub fn to_map(m: &MapSource) -> String {
    let mut out = String::new();
    let mut entity_no = 0usize;
    let sub: std::collections::HashMap<u32, &Vec<Brush>> = m.submodels.iter().map(|(i, b)| (*i, b)).collect();
    for e in &m.entities {
        let _ = writeln!(out, "// entity {entity_no}");
        out.push_str("{\n");
        for (k, v) in &e.keys {
            let _ = writeln!(out, "\"{k}\" \"{v}\"");
        }
        let brushes: Option<&Vec<Brush>> = if entity_no == 0 {
            Some(&m.world)
        } else {
            e.get("model").and_then(|v| v.strip_prefix('*')).and_then(|v| v.parse::<u32>().ok()).and_then(|i| sub.get(&i).copied())
        };
        if let Some(bs) = brushes {
            for (i, b) in bs.iter().enumerate() {
                write_brush(&mut out, i, b);
            }
        }
        out.push_str("}\n");
        entity_no += 1;
    }
    for sm in &m.models {
        let _ = writeln!(out, "// entity {entity_no}");
        out.push_str("{\n\"classname\" \"misc_model\"\n");
        // the index ties the entity to its static model when the map is read back (`parse_map`); the game never sees the key
        let _ = writeln!(out, "\"atlas_static\" \"{}\"", entity_no - m.entities.len());
        let _ = writeln!(out, "\"model\" \"{}\"", sm.name);
        let _ = writeln!(out, "\"origin\" \"{} {} {}\"", num(sm.origin[0]), num(sm.origin[1]), num(sm.origin[2]));
        let a = axis_to_angles(&sm.axis);
        let _ = writeln!(out, "\"angles\" \"{} {} {}\"", num(a[0]), num(a[1]), num(a[2]));
        if (sm.scale - 1.0).abs() > 0.0005 {
            let _ = writeln!(out, "\"modelscale\" \"{}\"", num(sm.scale));
        }
        out.push_str("}\n");
        entity_no += 1;
    }
    out
}
