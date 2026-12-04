//! Writing an edited `.map` back into a CoDOL (QA / 3.19) map zone: what can be changed without moving anything else in the zone.
//!
//! * **Entities.** The entity text nested in the collision map is replaced (it may change length; `ZoneBuilder` relocates what
//!   lies behind it).
//! * **Static models.** Moving, turning and scaling a model rewrites its draw record (origin, axis, scale), its culling bounds
//!   and, when the model has collision, its collision record (origin, inverse scaled axis, absolute bounds). Adding or deleting
//!   models rebuilds those three arrays and repairs the culling nodes' model lists; a new model copies the record of one of the
//!   same name. Such a structural change is staged before entity or brush edits in the same save.
//! * **Brushes.** Added, deleted and changed collision brushes of the world and of existing brush models are rewritten by
//!   [`clipwrite`](super::clipwrite) (new brushes without edge data; the BSP and the terrain keep their shape). New brush
//!   entities (a brush model that does not exist yet) are refused.
//!
//! Everything compared with what [`mapsrc::read`] finds in the zone, with the tolerance of the `.map`'s three decimals.

use super::mapsrc::{self, Brush, Entity, MapSource, StaticModel};
use super::Zone;
use anyhow::{bail, Context, Result};
use std::collections::HashSet;

/// The new bytes of the two assets an edit touches, and what changed.
#[derive(Debug, Default)]
pub struct Plan {
    pub world_asset: usize,
    pub clip_asset: usize,
    pub world_blob: Vec<u8>,
    pub clip_blob: Vec<u8>,
    pub models_changed: usize,
    pub collision_changed: usize,
    pub entities_changed: bool,
    /// Set when the world asset's bytes changed (static models, planes appended for new brushes).
    pub world_changed: bool,
    /// Set when the collision brushes were rewritten: how the old allocations of the collision asset became the new ones.
    pub rebuilt: Option<super::writer::Rebuilt>,
    pub notes: Vec<String>,
}

fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn put(b: &mut [u8], o: usize, v: f32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

fn close(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

fn angle_close(a: f64, b: f64, tol: f64) -> bool {
    let d = (a - b).rem_euclid(360.0);
    d.min(360.0 - d) <= tol
}

/// Whether two placements are the same within the precision of the `.map` text (three decimals).
fn same_angles(a: &StaticModel, b: &StaticModel) -> bool {
    (0..3).all(|k| angle_close(a.angles[k], b.angles[k], 0.002))
}

fn same_placement(a: &StaticModel, b: &StaticModel) -> bool {
    a.name == b.name && (0..3).all(|k| close(a.origin[k], b.origin[k], 0.002)) && same_angles(a, b) && close(a.scale, b.scale, 0.002)
}

/// The brushes that differ between the zone and the map: (world or brush model, index) of each.
fn brush_differences(orig: &MapSource, edited: &MapSource) -> Result<Vec<String>> {
    let mut diff = Vec::new();
    let same = |a: &Brush, b: &Brush| {
        a.sides.len() == b.sides.len()
            && a.sides.iter().zip(&b.sides).all(|(x, y)| (0..3).all(|k| close(x.normal[k], y.normal[k], 0.002)) && close(x.dist, y.dist, 0.06))
    };
    if orig.world.len() != edited.world.len() {
        bail!("the map has {} world brushes, the zone {}: adding or deleting brushes is not supported yet", edited.world.len(), orig.world.len());
    }
    for (i, (a, b)) in orig.world.iter().zip(&edited.world).enumerate() {
        if !same(a, b) {
            diff.push(format!("world brush {i}"));
        }
    }
    // brush models without brushes (triggers made of other things) do not appear in a .map: leave them out of the comparison
    let by_index = |m: &MapSource| -> std::collections::BTreeMap<u32, usize> { m.submodels.iter().enumerate().filter(|(_, (_, b))| !b.is_empty()).map(|(k, (i, _))| (*i, k)).collect() };
    let (oi, ei) = (by_index(orig), by_index(edited));
    if oi.keys().ne(ei.keys()) {
        bail!("the brush models of the map differ from the zone's (adding or removing brush entities is not supported yet)");
    }
    for (idx, &ok) in &oi {
        let (a, b) = (&orig.submodels[ok].1, &edited.submodels[ei[idx]].1);
        if a.len() != b.len() {
            bail!("brush model {idx} has {} brushes in the map and {} in the zone", b.len(), a.len());
        }
        for (i, (x, y)) in a.iter().zip(b).enumerate() {
            if !same(x, y) {
                diff.push(format!("brush model {idx}, brush {i}"));
            }
        }
    }
    Ok(diff)
}

fn entities_equal(a: &[Entity], b: &[Entity]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.keys == y.keys)
}

/// Entity text as the game reads it: one block per entity.
pub fn entity_text(entities: &[Entity]) -> String {
    let mut out = String::new();
    for e in entities {
        out.push_str("{\n");
        for (k, v) in &e.keys {
            out.push_str(&format!("\"{k}\" \"{v}\"\n"));
        }
        out.push_str("}\n");
    }
    out
}

fn asset_containing(zone: &Zone, offset: usize) -> Result<usize> {
    zone.assets.iter().position(|a| offset >= a.start && offset < a.start + a.extent).context("an offset lies in no asset")
}

/// What has to change in the zone to turn it into `edited`. `orig` is [`mapsrc::read`] of the same zone.
pub fn plan(zone: &Zone, orig: &MapSource, edited: &MapSource) -> Result<Plan> {
    plan_with(zone, orig, edited, super::clipwrite::Options::default())
}

/// [`plan`] with options for the collision rewrite.
pub fn plan_with(zone: &Zone, orig: &MapSource, edited: &MapSource, opts: super::clipwrite::Options) -> Result<Plan> {
    if !orig.collision {
        bail!("this zone holds only a type-42 addon map-entities record; writing it is not supported yet");
    }
    let brush_edit = opts.rebuild_bsp || match brush_differences(orig, edited) {
        Ok(d) => !d.is_empty(),
        // a different number of brushes is an edit the rewrite handles; a changed set of brush models is not
        Err(e) if e.to_string().contains("brush models of the map differ") => return Err(e),
        Err(_) => true,
    };
    let models_differ = orig.models.len() != edited.models.len();
    let lay = &orig.layout;
    let mut plan = Plan::default();
    let changed: Vec<usize> = if models_differ { Vec::new() } else { (0..orig.models.len()).filter(|&i| !same_placement(&orig.models[i], &edited.models[i])).collect() };
    let entities_changed = !entities_equal(&orig.entities, &edited.entities);

    let world_at = lay.draw.first().map(|d| d.0);
    let clip_at = if lay.entity_text.2 > 0 { Some(lay.entity_text.0) } else if lay.clip_statics.1 > 0 { Some(lay.clip_statics.0) } else { None };
    if ((models_differ || !changed.is_empty()) && world_at.is_none()) || (entities_changed && lay.entity_text.2 == 0) || (brush_edit && lay.clip_statics.1 == 0 && lay.entity_text.2 == 0) {
        bail!("this zone has no static models or entity text to write to");
    }
    if let Some(w) = world_at {
        plan.world_asset = asset_containing(zone, w)?;
        let a = &zone.assets[plan.world_asset];
        plan.world_blob = zone.data[a.start..a.start + a.extent].to_vec();
    }
    if let Some(c) = clip_at {
        plan.clip_asset = asset_containing(zone, c)?;
        let a = &zone.assets[plan.clip_asset];
        plan.clip_blob = zone.data[a.start..a.start + a.extent].to_vec();
    }
    let (world_start, clip_start) = (zone.assets.get(plan.world_asset).map_or(0, |a| a.start), zone.assets.get(plan.clip_asset).map_or(0, |a| a.start));

    let mut used_clip: HashSet<usize> = HashSet::new();
    if models_differ {
        if entities_changed || brush_edit {
            bail!("adding or deleting static models cannot share a save with entity or brush edits; save the structural change first");
        }
        plan_models(zone, orig, edited, &mut plan, world_start, clip_start)?;
    } else {
    for &i in &changed {
        let (old, new) = (&orig.models[i], &edited.models[i]);
        let (draw_at, list_index) = lay.draw[i];
        let d = draw_at - world_start;
        // an axis the user did not turn stays as the zone has it (it may not be a plain rotation, which angles cannot say)
        let keep_axis = same_angles(old, new);
        let new_axis: [[f32; 3]; 3] = std::array::from_fn(|r| std::array::from_fn(|c| if keep_axis { old.axis[r][c] } else { new.axis[r][c] } as f32));
        let new_origin: [f32; 3] = std::array::from_fn(|k| new.origin[k] as f32);
        let new_scale = if new.scale > 0.0 { new.scale as f32 } else { 1.0 };
        let (old_scale, old_origin) = (f32_at(&plan.world_blob, d + 48), [f32_at(&plan.world_blob, d), f32_at(&plan.world_blob, d + 4), f32_at(&plan.world_blob, d + 8)]);
        let old_axis: [[f32; 3]; 3] = std::array::from_fn(|r| std::array::from_fn(|c| f32_at(&plan.world_blob, d + 12 + 12 * r + 4 * c)));
        let pure_move = (0..3).all(|r| (0..3).all(|c| (old_axis[r][c] - new_axis[r][c]).abs() < 1e-3)) && (old_scale - new_scale).abs() < 1e-3;
        for k in 0..3 {
            put(&mut plan.world_blob, d + 4 * k, new_origin[k]);
        }
        for r in 0..3 {
            for c in 0..3 {
                put(&mut plan.world_blob, d + 12 + 12 * r + 4 * c, new_axis[r][c]);
            }
        }
        put(&mut plan.world_blob, d + 48, new_scale);
        let delta: [f32; 3] = std::array::from_fn(|k| new_origin[k] - old_origin[k]);
        let ratio = new_scale / old_scale.max(1e-6);

        // culling bounds of the model (mins, size, a copy of the mins used for lighting)
        let b = lay.insts - world_start + 36 * list_index;
        let (mins, size): ([f32; 3], [f32; 3]) = (std::array::from_fn(|k| f32_at(&plan.world_blob, b + 4 * k)), std::array::from_fn(|k| f32_at(&plan.world_blob, b + 12 + 4 * k)));
        if pure_move {
            for k in 0..3 {
                put(&mut plan.world_blob, b + 4 * k, mins[k] + delta[k]);
                let ground = f32_at(&plan.world_blob, b + 24 + 4 * k);
                put(&mut plan.world_blob, b + 24 + 4 * k, ground + delta[k]);
            }
        } else {
            // a turned or scaled model: a box around the sphere that holds the old box, scaled
            let centre: [f32; 3] = std::array::from_fn(|k| mins[k] + size[k] * 0.5 - old_origin[k]);
            let radius = ((centre.iter().map(|x| x * x).sum::<f32>()).sqrt() + (size.iter().map(|x| x * x).sum::<f32>()).sqrt() * 0.5) * ratio;
            for k in 0..3 {
                put(&mut plan.world_blob, b + 4 * k, new_origin[k] - radius);
                put(&mut plan.world_blob, b + 12 + 4 * k, radius * 2.0);
                put(&mut plan.world_blob, b + 24 + 4 * k, new_origin[k] - radius);
            }
        }

        // the collision record of the same model, found by origin and orientation
        let (c0, cn) = lay.clip_statics;
        for ci in 0..cn {
            let at = c0 + 76 * ci - clip_start;
            if used_clip.contains(&ci) || plan.clip_blob.len() < at + 76 {
                continue;
            }
            let o = [f32_at(&plan.clip_blob, at + 4), f32_at(&plan.clip_blob, at + 8), f32_at(&plan.clip_blob, at + 12)];
            if o != old_origin {
                continue;
            }
            // inverse scaled axis = transposed axis / scale (as the zone stores it)
            let matches_old = (0..3).all(|r| (0..3).all(|c| (f32_at(&plan.clip_blob, at + 16 + 12 * r + 4 * c) - old_axis[c][r] / old_scale).abs() < 2e-3));
            if !matches_old {
                continue;
            }
            used_clip.insert(ci);
            for k in 0..3 {
                put(&mut plan.clip_blob, at + 4 + 4 * k, new_origin[k]);
            }
            for r in 0..3 {
                for c in 0..3 {
                    put(&mut plan.clip_blob, at + 16 + 12 * r + 4 * c, new_axis[c][r] / new_scale);
                }
            }
            let (mid, half): ([f32; 3], [f32; 3]) = (std::array::from_fn(|k| f32_at(&plan.clip_blob, at + 52 + 4 * k)), std::array::from_fn(|k| f32_at(&plan.clip_blob, at + 64 + 4 * k)));
            if pure_move {
                for k in 0..3 {
                    put(&mut plan.clip_blob, at + 52 + 4 * k, mid[k] + delta[k]);
                }
            } else {
                let offset: [f32; 3] = std::array::from_fn(|k| mid[k] - old_origin[k]);
                let radius = ((offset.iter().map(|x| x * x).sum::<f32>()).sqrt() + (half.iter().map(|x| x * x).sum::<f32>()).sqrt()) * ratio;
                for k in 0..3 {
                    put(&mut plan.clip_blob, at + 52 + 4 * k, new_origin[k]);
                    put(&mut plan.clip_blob, at + 64 + 4 * k, radius);
                }
            }
            plan.collision_changed += 1;
            break;
        }
        plan.models_changed += 1;
    }
    }

    if entities_changed {
        let (hdr, at, n) = lay.entity_text;
        plan.clip_blob = crate::zonefiles::with_nested_text(&plan.clip_blob, (hdr - clip_start, at - clip_start, n), &entity_text(&edited.entities));
        plan.entities_changed = true;
    }
    if brush_edit && opts.render_new_brushes {
        // the faces of the new brushes as render surfaces; this edits the world asset before the planes are appended to it
        // (the planes lie in front of everything the surface writer touches)
        let mut faces: Vec<super::worldwrite::NewFace> = Vec::new();
        for b in super::clipwrite::added_world_brushes(orig, edited) {
            for (si, n, corners) in super::mapscene::brush_faces(&b) {
                faces.push(super::worldwrite::NewFace { corners, normal: n, material: b.sides[si].material.clone() });
            }
        }
        if !faces.is_empty() {
            if plan.world_blob.is_empty() {
                plan.world_asset = asset_containing(zone, lay.world_header)?;
                let a = &zone.assets[plan.world_asset];
                plan.world_blob = zone.data[a.start..a.start + a.extent].to_vec();
            }
            let added = super::worldwrite::add_surfaces(zone, &mut plan.world_blob, plan.world_asset, &faces)?;
            plan.world_changed = true;
            plan.notes.push(format!("render world: {} surfaces ({} vertices, {} triangles) added", added.surfaces, added.vertices, added.triangles));
            for s in added.skipped.iter().collect::<std::collections::BTreeSet<_>>() {
                plan.notes.push(format!("render world: skipped a face: {s}"));
            }
        }
    }
    if brush_edit {
        match super::clipwrite::rebuild(zone, &plan.clip_blob, orig, edited, opts)? {
            Some(rb) => {
                plan.clip_blob = rb.blob;
                plan.rebuilt = Some(rb.rebuilt);
                plan.notes.extend(rb.notes);
                // the new brushes' planes join the world's plane array (the collision map's sides point into it): they go behind the
                // last plane, and the count in the world header follows
                if !rb.new_planes.is_empty() {
                    let (wh, wp) = (lay.world_header, lay.world_planes);
                    if wp.1 == 0 && wp.0 == 0 {
                        bail!("this zone's world has no plane array to extend");
                    }
                    if plan.world_blob.is_empty() {
                        plan.world_asset = asset_containing(zone, wp.0)?;
                        let a = &zone.assets[plan.world_asset];
                        plan.world_blob = zone.data[a.start..a.start + a.extent].to_vec();
                    }
                    let ws = zone.assets[plan.world_asset].start;
                    let at = wp.0 + 20 * wp.1 - ws;
                    let mut bytes = Vec::with_capacity(20 * rb.new_planes.len());
                    for p in &rb.new_planes {
                        for k in 0..3 {
                            bytes.extend_from_slice(&p[k].to_le_bytes());
                        }
                        bytes.extend_from_slice(&p[3].to_le_bytes());
                        let axis_type = (0..3).find(|&a| p[a].abs() > 0.9999).map_or(3u8, |a| a as u8);
                        let signbits = (0..3).fold(0u8, |b, a| b | (((p[a] < 0.0) as u8) << a));
                        bytes.extend_from_slice(&[axis_type, signbits, 0, 0]);
                    }
                    plan.world_blob.splice(at..at, bytes);
                    let count_at = wh + 8 - ws;
                    let n = u32::from_le_bytes(plan.world_blob[count_at..count_at + 4].try_into().unwrap()) + rb.new_planes.len() as u32;
                    plan.world_blob[count_at..count_at + 4].copy_from_slice(&n.to_le_bytes());
                    plan.world_changed = true;
                }
            }
            None => {}
        }
    }
    if plan.models_changed == 0 && !plan.entities_changed && plan.rebuilt.is_none() {
        plan.notes.push("the map matches the zone: nothing to write".to_string());
    }
    Ok(plan)
}

fn rd16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn rd32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

/// Writes a model's placement into a 76-byte draw record (origin at 0, axis rows at 12, scale at 48).
fn put_placement(record: &mut [u8], old: &StaticModel, new: &StaticModel) {
    let keep = same_angles(old, new);
    for k in 0..3 {
        put(record, 4 * k, new.origin[k] as f32);
    }
    for r in 0..3 {
        for c in 0..3 {
            put(record, 12 + 12 * r + 4 * c, if keep { old.axis[r][c] } else { new.axis[r][c] } as f32);
        }
    }
    put(record, 48, if new.scale > 0.0 { new.scale as f32 } else { 1.0 });
}

/// Moves a 36-byte instance-bounds record with the model: a pure move shifts the box, a turn or scale grows it.
fn put_bounds(inst: &mut [u8], old: &StaticModel, new: &StaticModel) {
    let old_scale = old.scale.max(1e-6);
    let new_scale = if new.scale > 0.0 { new.scale } else { 1.0 };
    let pure = same_angles(old, new) && (old_scale - new_scale).abs() < 1e-3;
    let delta: [f32; 3] = std::array::from_fn(|k| (new.origin[k] - old.origin[k]) as f32);
    if pure {
        for k in 0..3 {
            put(inst, 4 * k, f32_at(inst, 4 * k) + delta[k]);
            put(inst, 24 + 4 * k, f32_at(inst, 24 + 4 * k) + delta[k]);
        }
    } else {
        let mins: [f32; 3] = std::array::from_fn(|k| f32_at(inst, 4 * k));
        let size: [f32; 3] = std::array::from_fn(|k| f32_at(inst, 12 + 4 * k));
        let centre: [f32; 3] = std::array::from_fn(|k| mins[k] + size[k] * 0.5 - old.origin[k] as f32);
        let ratio = new_scale as f32 / old_scale as f32;
        let radius = ((centre.iter().map(|x| x * x).sum::<f32>()).sqrt() + (size.iter().map(|x| x * x).sum::<f32>()).sqrt() * 0.5) * ratio;
        for k in 0..3 {
            put(inst, 4 * k, new.origin[k] as f32 - radius);
            put(inst, 12 + 4 * k, radius * 2.0);
            put(inst, 24 + 4 * k, new.origin[k] as f32 - radius);
        }
    }
}

/// Writes a model's placement into a 76-byte collision record (origin at 4, inverse scaled axis at 16, box at 52/64).
fn put_collision(record: &mut [u8], old: &StaticModel, new: &StaticModel) {
    let old_scale = old.scale.max(1e-6);
    let new_scale = if new.scale > 0.0 { new.scale } else { 1.0 };
    let keep = same_angles(old, new);
    for k in 0..3 {
        put(record, 4 + 4 * k, new.origin[k] as f32);
    }
    for r in 0..3 {
        for c in 0..3 {
            let v = if keep { old.axis[c][r] } else { new.axis[c][r] };
            put(record, 16 + 12 * r + 4 * c, v as f32 / new_scale as f32);
        }
    }
    let mid: [f32; 3] = std::array::from_fn(|k| f32_at(record, 52 + 4 * k));
    let half: [f32; 3] = std::array::from_fn(|k| f32_at(record, 64 + 4 * k));
    if keep && (old_scale - new_scale).abs() < 1e-3 {
        for k in 0..3 {
            put(record, 52 + 4 * k, mid[k] + (new.origin[k] - old.origin[k]) as f32);
        }
    } else {
        let offset: [f32; 3] = std::array::from_fn(|k| mid[k] - old.origin[k] as f32);
        let ratio = new_scale as f32 / old_scale as f32;
        let radius = ((offset.iter().map(|x| x * x).sum::<f32>()).sqrt() + (half.iter().map(|x| x * x).sum::<f32>()).sqrt()) * ratio;
        for k in 0..3 {
            put(record, 52 + 4 * k, new.origin[k] as f32);
            put(record, 64 + 4 * k, radius);
        }
    }
}

fn apply_edits(blob: &mut Vec<u8>, mut edits: Vec<(usize, usize, Vec<u8>)>) -> Result<()> {
    edits.sort_by_key(|e| std::cmp::Reverse(e.0));
    let mut previous = usize::MAX;
    for (at, old_len, bytes) in edits {
        if at + old_len > blob.len() {
            bail!("a static model edit lies outside its asset");
        }
        if at + old_len > previous {
            bail!("two static model edits overlap");
        }
        blob.splice(at..at + old_len, bytes);
        previous = at;
    }
    Ok(())
}

/// Adds and deletes static models: the world's draw and instance-bounds arrays and the collision map's records are rebuilt
/// from `edited`, and the culling nodes' model lists are repaired. Only called when the numbers differ and nothing else in
/// the map changed (the caller stages such a save).
fn plan_models(zone: &Zone, orig: &MapSource, edited: &MapSource, plan: &mut Plan, world_start: usize, clip_start: usize) -> Result<()> {
    let lay = &orig.layout;
    let n = orig.models.len();
    if n == 0 || lay.draw.len() != n || lay.insts == 0 || lay.static_count == 0 {
        bail!("this zone has no static model arrays to add to or delete from");
    }
    let draw_at = lay.draw[0].0;
    for (i, (at, _)) in lay.draw.iter().enumerate() {
        if *at != draw_at + 76 * i {
            bail!("the zone's static model draw records are not contiguous");
        }
    }
    let (draw, insts) = (draw_at - world_start, lay.insts - world_start);
    if draw + 76 * n > plan.world_blob.len() || insts + 36 * n > plan.world_blob.len() {
        bail!("the world asset does not hold its static model arrays");
    }

    // What each edited model was in the zone: the same placement keeps its record, anything else is a new model.
    let mut used = vec![false; n];
    let mut matched: Vec<Option<usize>> = vec![None; edited.models.len()];
    for (e, m) in edited.models.iter().enumerate() {
        if let Some(o) = (0..n).find(|&o| !used[o] && same_placement(&orig.models[o], m)) {
            used[o] = true;
            matched[e] = Some(o);
        }
    }
    let deleted: Vec<usize> = (0..n).filter(|&o| !used[o]).collect();
    let added: Vec<usize> = (0..edited.models.len()).filter(|&e| matched[e].is_none()).collect();
    if added.len() > u16::MAX as usize {
        bail!("too many static models to index in 16 bits");
    }

    // The collision record of each existing model, found by origin and orientation.
    let (c0, cn) = lay.clip_statics;
    let mut clip_of = vec![None; n];
    if c0 > 0 && cn > 0 && !plan.clip_blob.is_empty() {
        let mut taken = vec![false; cn];
        for (mi, m) in orig.models.iter().enumerate() {
            let old_scale = m.scale.max(1e-6);
            for ci in 0..cn {
                if taken[ci] {
                    continue;
                }
                let at = c0 + 76 * ci - clip_start;
                if at + 76 > plan.clip_blob.len() {
                    continue;
                }
                let o = [f32_at(&plan.clip_blob, at + 4), f32_at(&plan.clip_blob, at + 8), f32_at(&plan.clip_blob, at + 12)];
                if o != m.origin.map(|x| x as f32) {
                    continue;
                }
                let matches = (0..3).all(|r| (0..3).all(|c| (f32_at(&plan.clip_blob, at + 16 + 12 * r + 4 * c) - (m.axis[c][r] / old_scale) as f32).abs() < 2e-3));
                if matches {
                    clip_of[mi] = Some(ci);
                    taken[ci] = true;
                    break;
                }
            }
        }
    }

    let mut draws = Vec::with_capacity(76 * edited.models.len());
    let mut insts_bytes = Vec::with_capacity(36 * edited.models.len());
    let mut clips = Vec::with_capacity(76 * cn);
    let mut new_clip_count = 0usize;
    for (e, m) in edited.models.iter().enumerate() {
        let Some(template) = matched[e].or_else(|| orig.models.iter().position(|o| o.name == m.name)) else {
            bail!("no existing static model named {:?} to copy for the new one", m.name);
        };
        let old = &orig.models[template];
        let mut record = plan.world_blob[draw + 76 * template..draw + 76 * template + 76].to_vec();
        put_placement(&mut record, old, m);
        draws.extend_from_slice(&record);
        let mut bounds = plan.world_blob[insts + 36 * template..insts + 36 * template + 36].to_vec();
        put_bounds(&mut bounds, old, m);
        insts_bytes.extend_from_slice(&bounds);
        if let Some(ci) = clip_of[template] {
            let at = c0 + 76 * ci - clip_start;
            let mut record = plan.clip_blob[at..at + 76].to_vec();
            put_collision(&mut record, old, m);
            clips.extend_from_slice(&record);
            new_clip_count += 1;
        }
    }

    let mut world_edits = vec![
        (draw, 76 * n, draws),
        (insts, 36 * n, insts_bytes),
        (lay.static_count - world_start, 4, (edited.models.len() as u32).to_le_bytes().to_vec()),
    ];

    // The culling nodes list model indices in inline arrays that follow each cell's node array, in node order.
    let index_of: Vec<Option<u16>> = {
        let mut v = vec![None; n];
        for (e, o) in matched.iter().enumerate() {
            if let Some(o) = o {
                v[*o] = Some(e as u16);
            }
        }
        v
    };
    let additions: Vec<u16> = added.iter().map(|&e| e as u16).collect();
    let mut list_len: std::collections::HashMap<usize, u16> = Default::default();
    let mut list_edits: Vec<(usize, usize, Vec<u8>)> = Vec::new();
    let mut add_target: Option<usize> = None;
    for &(nodes, count) in &lay.cell_nodes {
        let mut cursor = nodes + 44 * count;
        for j in 0..count {
            let node = nodes + 44 * j;
            let entries = rd16(&zone.data, node + 34) as usize;
            if rd32(&zone.data, node + 36) != super::replay::INLINE {
                continue;
            }
            let list = cursor;
            cursor += 2 * entries;
            if list_len.contains_key(&list) {
                continue;
            }
            let mut values: Vec<u16> = (0..entries).map(|k| rd16(&zone.data, list + 2 * k)).filter_map(|v| index_of.get(v as usize).copied().flatten()).collect();
            if add_target.is_none() && !additions.is_empty() {
                add_target = Some(list);
                values.extend_from_slice(&additions);
            }
            if values.len() > u16::MAX as usize {
                bail!("a culling list would overflow 16 bits");
            }
            list_len.insert(list, values.len() as u16);
            list_edits.push((list - world_start, 2 * entries, values.iter().flat_map(|v| v.to_le_bytes()).collect()));
        }
    }
    for &(nodes, count) in &lay.cell_nodes {
        let mut cursor = nodes + 44 * count;
        for j in 0..count {
            let node = nodes + 44 * j;
            let entries = rd16(&zone.data, node + 34) as usize;
            if rd32(&zone.data, node + 36) != super::replay::INLINE {
                continue;
            }
            let list = cursor;
            cursor += 2 * entries;
            if let Some(&len) = list_len.get(&list) {
                world_edits.push((node + 34 - world_start, 2, len.to_le_bytes().to_vec()));
            }
        }
    }
    world_edits.extend(list_edits);
    apply_edits(&mut plan.world_blob, world_edits)?;

    if cn > 0 {
        let mut clip_edits = vec![
            (c0 - clip_start, 76 * cn, clips),
            (lay.clip_statics_count - clip_start, 4, (new_clip_count as u32).to_le_bytes().to_vec()),
        ];
        apply_edits(&mut plan.clip_blob, clip_edits.split_off(0))?;
    }
    plan.world_changed = true;
    plan.models_changed = deleted.len() + added.len();
    plan.notes.push(format!("static models: {} added, {} deleted ({} now)", added.len(), deleted.len(), edited.models.len()));
    Ok(())
}

/// The zone image with `plan` applied. The caller seals it (the image itself carries no key material).
pub fn build_image(zone: &Zone, plan: &Plan) -> Result<Vec<u8>> {
    let mut builder = super::writer::ZoneBuilder::from_zone(zone);
    if plan.models_changed > 0 || plan.world_changed {
        builder.replace_same_layout(plan.world_asset, plan.world_blob.clone());
    }
    if let Some(rb) = &plan.rebuilt {
        builder.replace_rebuilt(plan.clip_asset, plan.clip_blob.clone(), rb.clone());
    } else if plan.models_changed > 0 || plan.entities_changed {
        builder.replace_same_layout(plan.clip_asset, plan.clip_blob.clone());
    }
    Ok(builder.build(zone)?.image)
}

/// Plans and builds `edited` against `zone`. A static model count change is applied first, as its own revision, when the same
/// save also edits entities or brushes: their offsets would otherwise move under the array splice. Returns the combined plan
/// and the image to seal.
pub fn build(zone: &Zone, version: u32, orig: &MapSource, edited: &MapSource) -> Result<(Plan, Vec<u8>)> {
    let structural = orig.models.len() != edited.models.len();
    let entities_same = entities_equal(&orig.entities, &edited.entities);
    let brushes_same = brush_differences(orig, edited).is_ok_and(|d| d.is_empty());
    if structural && (!entities_same || !brushes_same) {
        let mut staged = edited.clone();
        staged.entities = orig.entities.clone();
        staged.world = orig.world.clone();
        staged.submodels = orig.submodels.clone();
        let stage = plan(zone, orig, &staged)?;
        let image = build_image(zone, &stage)?;
        let zone_a = Zone::from_image(version, image)?;
        let orig_a = mapsrc::read(&zone_a, &orig.name)?;
        let mut plan = plan(&zone_a, &orig_a, edited)?;
        let image = build_image(&zone_a, &plan)?;
        plan.models_changed += stage.models_changed;
        plan.collision_changed += stage.collision_changed;
        plan.world_changed |= stage.world_changed;
        plan.notes.extend(stage.notes);
        return Ok((plan, image));
    }
    let plan = plan(zone, orig, edited)?;
    let image = build_image(zone, &plan)?;
    Ok((plan, image))
}

/// Reads `map_text`, compares it with the zone at `zone_path` and writes the changed zone to `out` (unsigned).
pub fn apply(zone_path: &std::path::Path, key: &super::fastfile::ArchiveKey, map_text: &str, out: &std::path::Path) -> Result<Plan> {
    apply_with(zone_path, key, map_text, out, super::clipwrite::Options::default())
}

/// [`apply`] with options for the collision rewrite.
pub fn apply_with(zone_path: &std::path::Path, key: &super::fastfile::ArchiveKey, map_text: &str, out: &std::path::Path, opts: super::clipwrite::Options) -> Result<Plan> {
    let opened = super::fastfile::open(zone_path, key)?;
    let zone = Zone::from_image(opened.version, opened.image)?;
    let name = zone_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let orig = mapsrc::read(&zone, &name)?;
    let edited = mapsrc::parse_map(map_text)?;
    let (plan, image) = if opts.rebuild_bsp || opts.render_new_brushes {
        let plan = plan_with(&zone, &orig, &edited, opts)?;
        let image = build_image(&zone, &plan)?;
        (plan, image)
    } else {
        build(&zone, opened.version, &orig, &edited)?
    };
    let mut container = opened.container.clone();
    container.signed = false;
    std::fs::write(out, super::fastfile::seal(&image, opened.version, &container)?)?;
    Ok(plan)
}
