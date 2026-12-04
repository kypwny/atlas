//! Writing an edited .map back into a 3.19 zone: static models move / turn, entities change and grow, and what is not supported is refused.
use atlas::zone::{Zone, export, mapedit, mapsrc, mapwrite};
use std::path::PathBuf;

fn find(root: &std::path::Path, name: &str) -> PathBuf {
    export::zone_files(root).into_iter().find(|p| p.file_name().unwrap().to_string_lossy() == name).unwrap()
}

/// The text span of the static model entity with this index.
fn find_entity(text: &str, idx: usize) -> (usize, usize) {
    let start = text.find(&format!("\"atlas_static\" \"{idx}\"")).unwrap();
    let s = text[..start].rfind("{\n").unwrap();
    let e = start + text[start..].find("\n}\n").unwrap() + 3;
    (s, e)
}

fn block(m: &mapsrc::StaticModel, idx: usize, origin: [f64; 3], angles: [f64; 3], scale: f64) -> String {
    format!(
        "{{\n\"classname\" \"misc_model\"\n\"atlas_static\" \"{idx}\"\n\"model\" \"{}\"\n\"origin\" \"{} {} {}\"\n\"angles\" \"{} {} {}\"\n\"modelscale\" \"{}\"\n}}\n",
        m.name, origin[0], origin[1], origin[2], angles[0], angles[1], angles[2], scale
    )
}

#[test]
fn an_edited_map_goes_back_into_the_zone() {
    let Some(root) = std::env::var_os("CODOL_TEST_319").map(PathBuf::from) else { return };
    let key = export::find_key(&root).unwrap();
    for name in ["mp_bridge.ff", "mp_afghan.ff"] {
        let path = find(&root, name);
        let zone = Zone::open(&path, &key).unwrap();
        let orig = mapsrc::read(&zone, name).unwrap();
        let map = mapsrc::to_map(&orig);
        let dir = std::env::temp_dir().join(format!("atlas_map2zone_{}_{}", name, std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        // 1. the map as exported matches the zone: nothing to write
        let parsed = mapsrc::parse_map(&map).unwrap();
        assert_eq!(parsed.entities.len(), orig.entities.len(), "{name}");
        assert_eq!(parsed.models.len(), orig.models.len(), "{name}");
        let plan = mapwrite::plan(&zone, &orig, &parsed).unwrap();
        assert_eq!((plan.models_changed, plan.entities_changed), (0, false), "{name}: an unedited map changed something: {:?}", plan.notes);

        // 2. edit the text: move model 0 by +100 in x, turn model 1 by 90 degrees of yaw and double its scale, change an
        //    entity key, add an entity
        let (o0, o1) = (orig.models[0].clone(), orig.models[1].clone());
        let mut edited = map.clone();
        let a1 = mapsrc::axis_to_angles(&o1.axis);
        let (s1, e1) = find_entity(&edited, 1);
        edited.replace_range(s1..e1, &block(&o1, 1, o1.origin, [a1[0], (a1[1] + 90.0) % 360.0, a1[2]], o1.scale * 2.0));
        let a0 = mapsrc::axis_to_angles(&o0.axis);
        let (s0, e0) = find_entity(&edited, 0);
        edited.replace_range(s0..e0, &block(&o0, 0, [o0.origin[0] + 100.0, o0.origin[1], o0.origin[2]], a0, o0.scale));
        edited = edited.replacen("\"classname\" \"worldspawn\"\n", "\"classname\" \"worldspawn\"\n\"atlas_test_key\" \"edited\"\n", 1);
        let tail = edited.rfind("// entity").unwrap();
        edited.insert_str(tail, "// entity new\n{\n\"classname\" \"script_origin\"\n\"targetname\" \"atlas_m7\"\n\"origin\" \"5 6 7\"\n}\n");

        let out = dir.join("out.ff");
        let plan = mapwrite::apply(&path, &key, &edited, &out).unwrap();
        assert_eq!(plan.models_changed, 2, "{name}");
        assert!(plan.entities_changed, "{name}");
        println!("{name}: {} models changed, {} with collision", plan.models_changed, plan.collision_changed);

        // 3. read the result back
        let after_zone = Zone::open(&out, &key).unwrap();
        let after = mapsrc::read(&after_zone, name).unwrap();
        assert_eq!(after.models.len(), orig.models.len(), "{name}");
        assert_eq!(after.entities.len(), orig.entities.len() + 1, "{name}");
        assert_eq!(after.entities[0].get("atlas_test_key"), Some("edited"), "{name}");
        assert_eq!(after.entities.last().unwrap().get("targetname"), Some("atlas_m7"), "{name}");
        let m0 = &after.models[0];
        assert!((m0.origin[0] - (o0.origin[0] + 100.0)).abs() < 0.01 && (m0.origin[1] - o0.origin[1]).abs() < 0.01, "{name}: model 0 {:?} vs {:?}", m0.origin, o0.origin);
        let m1 = &after.models[1];
        assert!((m1.scale - o1.scale * 2.0).abs() < 1e-3, "{name}: scale {}", m1.scale);
        let ang = mapsrc::axis_to_angles(&m1.axis);
        let want = (a1[1] + 90.0) % 360.0;
        let d = (ang[1] - want).rem_euclid(360.0);
        assert!(d.min(360.0 - d) < 0.05, "{name}: yaw {} vs {want}", ang[1]);
        // everything else is untouched
        for i in 2..orig.models.len() {
            assert_eq!(after.models[i].origin, orig.models[i].origin, "{name}: model {i} moved");
            assert_eq!(after.models[i].axis, orig.models[i].axis, "{name}: model {i} turned");
        }
        assert_eq!(after.world.len(), orig.world.len());
        assert_eq!(after.submodels.len(), orig.submodels.len());

        // 4. what is not supported is refused
        let (s, e) = find_entity(&map, 3);
        let mut deleted = map.clone();
        deleted.replace_range(s..e, "");
        let err = mapwrite::apply(&path, &key, &deleted, &dir.join("no.ff")).unwrap_err().to_string();
        assert!(err.contains("static model"), "{name}: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A model that has collision: its collision record moves with it (origin, inverse scaled axis, absolute bounds), the rest stays.
#[test]
fn collision_of_a_moved_static_model_moves_too() {
    let Some(root) = std::env::var_os("CODOL_TEST_319").map(PathBuf::from) else { return };
    let key = export::find_key(&root).unwrap();
    let name = "mp_bridge.ff";
    let path = find(&root, name);
    let zone = Zone::open(&path, &key).unwrap();
    let orig = mapsrc::read(&zone, name).unwrap();
    let f = |z: &Zone, o: usize| f32::from_le_bytes(z.data[o..o + 4].try_into().unwrap());
    let (c0, cn) = orig.layout.clip_statics;
    // a model and the collision record at its origin
    let (mi, ci) = (0..orig.models.len())
        .find_map(|mi| {
            let (at, _) = orig.layout.draw[mi];
            let o = [f(&zone, at), f(&zone, at + 4), f(&zone, at + 8)];
            (0..cn).find(|&ci| [f(&zone, c0 + 76 * ci + 4), f(&zone, c0 + 76 * ci + 8), f(&zone, c0 + 76 * ci + 12)] == o).map(|ci| (mi, ci))
        })
        .expect("a static model with collision");
    let before_mid: Vec<f32> = (0..3).map(|k| f(&zone, c0 + 76 * ci + 52 + 4 * k)).collect();
    let m = orig.models[mi].clone();
    let mut map = mapsrc::to_map(&orig);
    let (s, e) = find_entity(&map, mi);
    map.replace_range(s..e, &block(&m, mi, [m.origin[0], m.origin[1] + 64.0, m.origin[2]], m.angles, m.scale));
    let out = std::env::temp_dir().join(format!("atlas_map2zone_coll_{}.ff", std::process::id()));
    let plan = mapwrite::apply(&path, &key, &map, &out).unwrap();
    assert_eq!((plan.models_changed, plan.collision_changed, plan.entities_changed), (1, 1, false));
    let after = Zone::open(&out, &key).unwrap();
    let a = mapsrc::read(&after, name).unwrap();
    assert_eq!(a.layout.clip_statics, orig.layout.clip_statics);
    let at = c0 + 76 * ci;
    assert!((f(&after, at + 8) as f64 - (m.origin[1] + 64.0)).abs() < 0.01, "collision origin y");
    assert!((f(&after, at + 4) as f64 - m.origin[0]).abs() < 0.01, "collision origin x");
    assert!((f(&after, at + 56) - (before_mid[1] + 64.0)).abs() < 0.01, "collision bounds follow");
    assert!((a.models[mi].origin[1] - (m.origin[1] + 64.0)).abs() < 0.01, "draw record");
    // an unchanged neighbour keeps its collision record
    let other = (ci + 1) % cn;
    for k in 0..19 {
        assert_eq!(f(&zone, c0 + 76 * other + 4 + 4 * k).to_bits(), f(&after, c0 + 76 * other + 4 + 4 * k).to_bits());
    }
    let _ = std::fs::remove_file(out);
}

fn brush_span(text: &str, idx: usize) -> (usize, usize) {
    let start = text.find(&format!("// brush {idx}\n{{\n")).unwrap();
    let end = start + text[start..].find("\n}\n").unwrap() + 3;
    (start, end)
}

/// Brushes deleted, added and changed in the .map go back into the collision map; the trees find them, the rest is untouched.
#[test]
fn brushes_can_be_deleted_added_and_changed() {
    let Some(root) = std::env::var_os("CODOL_TEST_319").map(PathBuf::from) else { return };
    let key = export::find_key(&root).unwrap();
    for name in ["mp_dr_cistern.ff", "mp_bridge.ff"] {
        let path = find(&root, name);
        let zone = Zone::open(&path, &key).unwrap();
        let orig = mapsrc::read(&zone, name).unwrap();
        let before_tree = atlas::zone::colltree::read(&zone).unwrap();
        let map = mapsrc::to_map(&orig);

        // delete world brush 5, move brush 7 by 24 units in x (a changed brush), and add a 64 unit cube at the origin
        let mut edited = map.clone();
        let (s7, e7) = brush_span(&edited, 7);
        let moved = {
            let block = &edited[s7..e7];
            let mut out = String::new();
            for line in block.lines() {
                if line.starts_with('(') {
                    let mut rebuilt = String::new();
                    let mut rest = line;
                    for _ in 0..3 {
                        let open = rest.find('(').unwrap();
                        let close = rest.find(')').unwrap();
                        let t: Vec<f64> = rest[open + 1..close].split_whitespace().map(|x| x.parse().unwrap()).collect();
                        rebuilt.push_str(&format!("( {} {} {} ) ", t[0] + 24.0, t[1], t[2]));
                        rest = &rest[close + 1..];
                    }
                    out.push_str(&rebuilt);
                    out.push_str(rest.trim_start());
                } else {
                    out.push_str(line);
                }
                out.push('\n');
            }
            out
        };
        edited.replace_range(s7..e7, &moved);
        let (s5, e5) = brush_span(&edited, 5);
        edited.replace_range(s5..e5, "");
        // a 64 unit cube, written by the exporter itself so that the plane winding is right
        let side = |n: [f64; 3], d: f64| mapsrc::Side { normal: n, dist: d, material: "caulk".into() };
        let cube_brush = mapsrc::Brush {
            sides: vec![side([-1.0, 0.0, 0.0], 0.0), side([1.0, 0.0, 0.0], 64.0), side([0.0, -1.0, 0.0], 0.0), side([0.0, 1.0, 0.0], 64.0), side([0.0, 0.0, -1.0], 0.0), side([0.0, 0.0, 1.0], 64.0)],
            contents: 1,
            id: mapsrc::NO_ID,
        };
        let cube_map = mapsrc::to_map(&mapsrc::MapSource { entities: vec![mapsrc::Entity { keys: vec![("classname".into(), "worldspawn".into())] }], world: vec![cube_brush], ..Default::default() });
        let cube_start = cube_map.find("// brush 0").unwrap();
        let cube = format!("{}
", cube_map[cube_start..].trim_end().trim_end_matches('}').trim_end()).replace("// brush 0", "// brush new");
        // into the world entity: before its closing brace
        let world_end = edited.find("\n}\n// entity 1\n").unwrap() + 1;
        edited.insert_str(world_end, &cube);

        let dir = std::env::temp_dir().join(format!("atlas_brushes_{}_{}", name, std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out.ff");
        let plan = mapwrite::apply(&path, &key, &edited, &out).unwrap();
        println!("{name}: {:?}", plan.notes);
        assert!(plan.rebuilt.is_some(), "{name}");

        let after_zone = Zone::open(&out, &key).unwrap();
        let after = mapsrc::read(&after_zone, name).unwrap();
        // the old brush 5 is gone (contents 0), brush 7 became a new brush, one cube is new: world = orig - 2 + 2 + 1
        // deleted brushes stay in the arrays with contents 0; two went (brush 5, the old brush 7) and two came (the cube, the moved brush)
        let tot = |m: &mapsrc::MapSource| m.submodels.iter().map(|s| s.1.len()).sum::<usize>();
        println!("{name}: world {} -> {}, brush model brushes {} -> {}, models with brushes {} -> {}", orig.world.len(), after.world.len(), tot(&orig), tot(&after), orig.submodels.iter().filter(|s| !s.1.is_empty()).count(), after.submodels.iter().filter(|s| !s.1.is_empty()).count());
        assert_eq!(after.world.len(), orig.world.len() + 2, "{name}: world brush records");
        assert_eq!(after.world.iter().filter(|b| b.contents != 0).count(), orig.world.iter().filter(|b| b.contents != 0).count(), "{name}: brushes in play");
        let has = |m: &mapsrc::MapSource, f: &dyn Fn(&mapsrc::Brush) -> bool| m.world.iter().filter(|b| b.contents != 0).any(|b| f(b));
        // a cube: six planes at 0 and 64
        let is_cube = |b: &mapsrc::Brush| b.sides.len() >= 6 && b.sides.iter().filter(|s| (s.dist - 64.0).abs() < 0.1 || s.dist.abs() < 0.1).count() >= 6;
        assert!(has(&after, &is_cube), "{name}: the new cube is not there");
        // the moved brush: the same planes shifted by 24 in x, as a set (a rewritten brush keeps its non-axial planes and gets its
        // six axial ones from its bounds, so the order and the list can differ)
        let moved7 = &orig.world[7];
        let shifted: Vec<([f64; 3], f64)> = moved7.sides.iter().map(|y| (y.normal, y.dist + 24.0 * y.normal[0])).collect();
        let near = |x: &mapsrc::Side, n: &[f64; 3], d: f64| (0..3).all(|k| (x.normal[k] - n[k]).abs() < 0.01) && (x.dist - d).abs() < 0.2;
        if !has(&after, &|b| shifted.iter().all(|(n, d)| b.sides.iter().any(|x| near(x, n, *d))) && b.sides.iter().all(|x| shifted.iter().any(|(n, d)| near(x, n, *d)))) {
            println!("expected planes {:?}", shifted);
            for b in after.world.iter().filter(|b| b.contents != 0 && b.id as usize >= before_tree.boxes.len()) {
                println!("new brush {}: {:?}", b.id, b.sides.iter().map(|x| (x.normal, x.dist)).collect::<Vec<_>>());
            }
        }
        assert!(
            has(&after, &|b| shifted.iter().all(|(n, d)| b.sides.iter().any(|x| near(x, n, *d))) && b.sides.iter().all(|x| shifted.iter().any(|(n, d)| near(x, n, *d)))),
            "{name}: the moved brush is not there"
        );
        // brush models are untouched
        assert_eq!(after.submodels.iter().filter(|s| !s.1.is_empty()).count(), orig.submodels.iter().filter(|s| !s.1.is_empty()).count());
        // the trees are sound: every brush that is in play is listed by some leaf tree and found by walking it
        let t = atlas::zone::colltree::read(&after_zone).unwrap();
        let mut found = vec![false; t.boxes.len()];
        for &root in &t.leaf_roots {
            let mut mine = Vec::new();
            t.tree_brushes(root, &mut mine);
            for b in mine {
                if t.tree.query(root, &t.boxes[b as usize]).contains(&b) {
                    found[b as usize] = true;
                }
            }
        }
        let new_ids: Vec<usize> = after.world.iter().map(|b| b.id as usize).filter(|&i| i >= before_tree.boxes.len()).collect();
        assert_eq!(new_ids.len(), 2, "{name}: two new brushes expected");
        for id in &new_ids {
            assert!(found[*id], "{name}: new brush {id} is in no leaf tree");
        }
        assert_eq!(t.contents[orig.world[5].id as usize], 0, "{name}: the deleted brush still has contents");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The BSP built again: the zone reads back, and every brush is listed by the tree of each leaf its box overlaps.
#[test]
fn a_rebuilt_bsp_reaches_every_brush() {
    let Some(root) = std::env::var_os("CODOL_TEST_319").map(PathBuf::from) else { return };
    let key = export::find_key(&root).unwrap();
    let name = "mp_dr_cistern.ff";
    let path = find(&root, name);
    let zone = Zone::open(&path, &key).unwrap();
    let orig = mapsrc::read(&zone, name).unwrap();
    let map = mapsrc::to_map(&orig);
    let out = std::env::temp_dir().join(format!("atlas_bsp_{}.ff", std::process::id()));
    let opts = atlas::zone::clipwrite::Options { rebuild_bsp: true, ..Default::default() };
    let plan = mapwrite::apply_with(&path, &key, &map, &out, opts).unwrap();
    assert!(plan.rebuilt.is_some());
    let after = Zone::open(&out, &key).unwrap();
    let t = atlas::zone::colltree::read(&after).unwrap();
    let before = atlas::zone::colltree::read(&zone).unwrap();
    assert!(t.bsp.leaves.len() != before.bsp.leaves.len(), "the BSP was not replaced");
    let mut listed: Vec<std::collections::HashSet<u16>> = Vec::new();
    for &r in &t.leaf_root_of {
        let mut v = Vec::new();
        if r != 0 {
            t.tree_brushes(r, &mut v);
        }
        listed.push(v.into_iter().collect());
    }
    for &b in &t.roots[0].1 {
        let bx = t.boxes[b as usize];
        for l in t.bsp.leaves_in(&bx) {
            assert!(listed[l].contains(&b), "brush {b} overlaps leaf {l}, whose tree does not list it");
        }
    }
    // the tree of every leaf finds what it lists
    for (l, &r) in t.leaf_root_of.iter().enumerate() {
        if r != 0 {
            for &b in &listed[l] {
                assert!(t.tree.query(r, &t.boxes[b as usize]).contains(&b), "leaf {l}: brush {b} listed but not found");
            }
        }
    }
    // the terrain collision is still reached from the new leaves: the same partitions, the same triangles
    let (t0, t1) = (atlas::zone::terrain::read(&zone).unwrap(), atlas::zone::terrain::read(&after).unwrap());
    let ids = |t: &atlas::zone::terrain::Terrain| -> Vec<u32> { t.reachable_partitions().into_iter().map(|p| p.0).collect() };
    assert_eq!(ids(&t0), ids(&t1), "terrain partitions reached from the BSP changed");
    assert_eq!(t0.triangles().len(), t1.triangles().len());
    assert!(t1.nodes.len() > t0.nodes.len(), "no tree roots were copied for the new leaves");
    // the roots the new leaves list are the old roots (no more, no fewer), and each sits in leaves its box touches
    let root_set = |t: &atlas::zone::terrain::Terrain| -> std::collections::BTreeSet<[u32; 6]> {
        let mut set = std::collections::BTreeSet::new();
        for &(first, count) in &t.leaf_ranges {
            for c in first as usize..first as usize + count as usize {
                let n = &t.nodes[c];
                set.insert([n.origin[0].to_bits(), n.origin[1].to_bits(), n.origin[2].to_bits(), n.half[0].to_bits(), n.half[1].to_bits(), n.half[2].to_bits()]);
            }
        }
        set
    };
    assert_eq!(root_set(&t0), root_set(&t1), "the terrain tree roots the leaves list changed");
    for (l, &(first, count)) in t1.leaf_ranges.iter().enumerate() {
        for c in first as usize..first as usize + count as usize {
            let n = &t1.nodes[c];
            let b = &t.bsp.leaves[l].bounds;
            assert!((0..3).all(|k| n.origin[k] - n.half[k] <= b.hi[k] && b.lo[k] <= n.origin[k] + n.half[k]), "leaf {l} lists a terrain tree that does not touch it");
        }
    }
    // everything but the BSP and brushes is as it was
    let a = mapsrc::read(&after, name).unwrap();
    assert_eq!(a.models.len(), orig.models.len());
    assert_eq!(a.entities.len(), orig.entities.len());
    let _ = std::fs::remove_file(out);
}

/// A new brush gets render surfaces: the world stays sound by the invariants of the shipped maps, and the viewer's reader finds
/// the cube's faces (six quads: 24 vertices, 12 triangles).
#[test]
fn a_new_brush_is_drawn() {
    let Some(root) = std::env::var_os("CODOL_TEST_319").map(PathBuf::from) else { return };
    let key = export::find_key(&root).unwrap();
    for name in ["mp_dr_cistern.ff", "mp_nuked.ff"] {
        let path = find(&root, name);
        let zone = Zone::open(&path, &key).unwrap();
        assert!(atlas::zone::worldwrite::check(&zone).unwrap().is_empty(), "{name}: the shipped zone fails the check");
        let orig = mapsrc::read(&zone, name).unwrap();
        let (before, materials, _, _) = atlas::zone::world::map_of_zone(&zone).unwrap();
        let map = mapsrc::to_map(&orig);
        let mut done = false;
        for material in materials.iter().take(40) {
            let side = |n: [f64; 3], d: f64| mapsrc::Side { normal: n, dist: d, material: material.clone() };
            let cube_brush = mapsrc::Brush {
                sides: vec![side([-1.0, 0.0, 0.0], 0.0), side([1.0, 0.0, 0.0], 64.0), side([0.0, -1.0, 0.0], 0.0), side([0.0, 1.0, 0.0], 64.0), side([0.0, 0.0, -1.0], 0.0), side([0.0, 0.0, 1.0], 64.0)],
                contents: 1,
                id: mapsrc::NO_ID,
            };
            let cube_map = mapsrc::to_map(&mapsrc::MapSource { entities: vec![mapsrc::Entity { keys: vec![("classname".into(), "worldspawn".into())] }], world: vec![cube_brush], ..Default::default() });
            let cube_start = cube_map.find("// brush 0").unwrap();
            let cube = format!("{}\n", cube_map[cube_start..].trim_end().trim_end_matches('}').trim_end()).replace("// brush 0", "// brush new");
            let mut edited = map.clone();
            let world_end = edited.find("\n}\n// entity 1\n").unwrap() + 1;
            edited.insert_str(world_end, &cube);
            let out = std::env::temp_dir().join(format!("atlas_render_{}_{}.ff", name, std::process::id()));
            let opts = atlas::zone::clipwrite::Options { render_new_brushes: true, ..Default::default() };
            let plan = mapwrite::apply_with(&path, &key, &edited, &out, opts).unwrap();
            if !plan.notes.iter().any(|n| n.contains("render world: 6 surfaces")) {
                let _ = std::fs::remove_file(&out);
                continue;
            }
            println!("{name}: material {material}: {:?}", plan.notes);
            let after = Zone::open(&out, &key).unwrap();
            let bad = atlas::zone::worldwrite::check(&after).unwrap();
            assert!(bad.is_empty(), "{name}: {:?}", &bad[..bad.len().min(8)]);
            let (m1, _, _, _) = atlas::zone::world::map_of_zone(&after).unwrap();
            let (v0, t0) = (before.vertex_count(), before.triangle_count());
            let (v1, t1) = (m1.vertex_count(), m1.triangle_count());
            println!("{name}: vertices {v0} -> {v1}, triangles {t0} -> {t1}");
            assert_eq!((v1 - v0, t1 - t0), (24, 12), "{name}");
            // the cube's corners are among the vertices
            let has = |p: [f32; 3]| m1.surfaces.iter().flat_map(|s| s.vertices.iter()).any(|v| (0..3).all(|k| (v.pos[k] - p[k]).abs() < 0.01));
            assert!(has([0.0, 0.0, 0.0]) && has([64.0, 64.0, 64.0]) && has([64.0, 0.0, 64.0]), "{name}: cube corners missing");
            let _ = std::fs::remove_file(&out);
            done = true;
            break;
        }
        assert!(done, "{name}: no material of the map could be used");
    }
}

/// The edit session owns the zone and its working source together: saving writes the edit and makes the written zone the new
/// baseline, while undo/redo only move the working source (an edit can be redone after a save, or undone before one).
#[test]
fn the_edit_session_saves_and_undoes() {
    let Some(root) = std::env::var_os("CODOL_TEST_319").map(PathBuf::from) else { return };
    let key = export::find_key(&root).unwrap();
    let path = find(&root, "mp_bridge.ff");
    let mut edit = mapedit::MapEdit::open(&path, &key).unwrap();
    assert!(!edit.is_dirty() && !edit.can_undo());
    assert_eq!(edit.source().models.len(), edit.baseline().models.len(), "the session opens the zone's own source");
    let before = edit.source().models[0].clone();

    edit.checkpoint();
    edit.source_mut().models[0].origin[0] = before.origin[0] + 25.0;
    assert!(edit.is_dirty());
    let plan = edit.plan().unwrap();
    assert_eq!(plan.models_changed, 1, "{:?}", plan.notes);

    let out = std::env::temp_dir().join(format!("atlas_mapedit_{}.ff", std::process::id()));
    edit.save(&out).unwrap();
    assert!(!edit.is_dirty(), "saving clears the dirty mark");

    let after_zone = Zone::open(&out, &key).unwrap();
    let after = mapsrc::read(&after_zone, "mp_bridge").unwrap();
    assert!((after.models[0].origin[0] - (before.origin[0] + 25.0)).abs() < 0.01, "saved origin {:?}", after.models[0].origin);
    let again = edit.plan().unwrap();
    assert_eq!((again.models_changed, again.entities_changed), (0, false), "the written zone is the new baseline: {:?}", again.notes);

    assert!(edit.undo());
    assert!((edit.source().models[0].origin[0] - before.origin[0]).abs() < 1e-9);
    assert!(edit.redo());
    assert!((edit.source().models[0].origin[0] - (before.origin[0] + 25.0)).abs() < 1e-9);
    let _ = std::fs::remove_file(&out);
}

/// Static models can be added and deleted: the draw, bounds and collision arrays and the culling lists follow, the zone reads
/// back, and the world's structural check still holds.
#[test]
fn static_models_can_be_added_and_deleted() {
    let Some(root) = std::env::var_os("CODOL_TEST_319").map(PathBuf::from) else { return };
    let key = export::find_key(&root).unwrap();
    let path = find(&root, "mp_bridge.ff");
    let mut edit = mapedit::MapEdit::open(&path, &key).unwrap();
    let before = edit.source().models.len();
    edit.checkpoint();

    let mut copy = edit.source().models[0].clone();
    copy.origin[0] += 64.0;
    let copy_origin = copy.origin;
    edit.source_mut().models.push(copy);
    let out = std::env::temp_dir().join(format!("atlas_add_model_{}.ff", std::process::id()));
    assert!(!out.exists());
    // undo before saving touches no file; redo brings the edit back
    assert!(edit.undo());
    assert!(!out.exists(), "undo must not write the zone");
    assert!(edit.redo());
    let plan = edit.save(&out).unwrap();
    assert!(plan.models_changed >= 1, "{:?}", plan.notes);

    let zone = Zone::open(&out, &key).unwrap();
    let after = mapsrc::read(&zone, "mp_bridge").unwrap();
    assert_eq!(after.models.len(), before + 1, "the added model must be in the written zone");
    let last = after.models.last().unwrap();
    assert!((last.origin[0] - copy_origin[0]).abs() < 0.01 && (last.origin[1] - copy_origin[1]).abs() < 0.01 && (last.origin[2] - copy_origin[2]).abs() < 0.01, "placement {:?} vs {copy_origin:?}", last.origin);
    let bad = atlas::zone::worldwrite::check(&zone).unwrap();
    assert!(bad.is_empty(), "{:?}", &bad[..bad.len().min(8)]);

    // delete the model that was just added
    edit.checkpoint();
    let n = edit.source().models.len();
    edit.source_mut().models.remove(n - 1);
    let out = std::env::temp_dir().join(format!("atlas_del_model_{}.ff", std::process::id()));
    edit.save(&out).unwrap();
    let zone = Zone::open(&out, &key).unwrap();
    let back = mapsrc::read(&zone, "mp_bridge").unwrap();
    assert_eq!(back.models.len(), before, "the deleted model must be gone");
    let bad = atlas::zone::worldwrite::check(&zone).unwrap();
    assert!(bad.is_empty(), "{:?}", &bad[..bad.len().min(8)]);

    // delete the first model: every later model index (and the culling lists that name them) shifts down
    let second = edit.source().models[1].clone();
    edit.checkpoint();
    edit.source_mut().models.remove(0);
    let out = std::env::temp_dir().join(format!("atlas_del_model0_{}.ff", std::process::id()));
    edit.save(&out).unwrap();
    let zone = Zone::open(&out, &key).unwrap();
    let shifted = mapsrc::read(&zone, "mp_bridge").unwrap();
    assert_eq!(shifted.models.len(), before - 1);
    let first = &shifted.models[0];
    assert_eq!(first.name, second.name, "the old second model must now be first");
    assert!((first.origin[0] - second.origin[0]).abs() < 0.01 && (first.origin[1] - second.origin[1]).abs() < 0.01, "{:?} vs {:?}", first.origin, second.origin);
    let bad = atlas::zone::worldwrite::check(&zone).unwrap();
    assert!(bad.is_empty(), "{:?}", &bad[..bad.len().min(8)]);
    let _ = std::fs::remove_file(&out);
}

/// A structural static model change and an entity edit in one save: the save stages the structural change first, then applies
/// the entity edit, so both land in the written zone.
#[test]
fn a_structural_edit_and_an_entity_edit_save_together() {
    let Some(root) = std::env::var_os("CODOL_TEST_319").map(PathBuf::from) else { return };
    let key = export::find_key(&root).unwrap();
    let path = find(&root, "mp_bridge.ff");
    let mut edit = mapedit::MapEdit::open(&path, &key).unwrap();
    let (models_before, entities_before) = (edit.source().models.len(), edit.source().entities.len());
    edit.checkpoint();
    let mut copy = edit.source().models[0].clone();
    copy.origin[1] += 32.0;
    let copy_origin = copy.origin;
    let source = edit.source_mut();
    source.models.push(copy);
    source.entities.push(mapsrc::Entity {
        keys: vec![
            ("classname".into(), "script_origin".into()),
            ("targetname".into(), "atlas_combined".into()),
            ("origin".into(), "1 2 3".into()),
        ],
    });
    let out = std::env::temp_dir().join(format!("atlas_combined_{}.ff", std::process::id()));
    edit.save(&out).unwrap();

    let zone = Zone::open(&out, &key).unwrap();
    let after = mapsrc::read(&zone, "mp_bridge").unwrap();
    assert_eq!(after.models.len(), models_before + 1, "the added model is there");
    assert_eq!(after.entities.len(), entities_before + 1, "the added entity is there");
    let last = after.models.last().unwrap();
    assert!((last.origin[1] - copy_origin[1]).abs() < 0.01, "placement {:?} vs {copy_origin:?}", last.origin);
    assert_eq!(after.entities.last().unwrap().get("targetname"), Some("atlas_combined"));
    let bad = atlas::zone::worldwrite::check(&zone).unwrap();
    assert!(bad.is_empty(), "{:?}", &bad[..bad.len().min(8)]);

    // delete the added entity again; the entity text is rewritten
    edit.checkpoint();
    let n = edit.source().entities.len();
    edit.source_mut().entities.remove(n - 1);
    let out = std::env::temp_dir().join(format!("atlas_combined_del_{}.ff", std::process::id()));
    edit.save(&out).unwrap();
    let zone = Zone::open(&out, &key).unwrap();
    let after = mapsrc::read(&zone, "mp_bridge").unwrap();
    assert_eq!(after.entities.len(), entities_before, "the added entity must be gone");
    assert!(!after.entities.iter().any(|e| e.get("targetname") == Some("atlas_combined")));
    let _ = std::fs::remove_file(&out);
}

/// A zone materialised from `ff_*.ifs` edits and saves like a loose one: the cache file is read, never rewritten.
#[test]
fn editing_an_ifs_zone_leaves_the_cached_zone_untouched() {
    let Some(root) = std::env::var_os("CODOL_IIPS").map(PathBuf::from) else { return };
    let Some(store) = atlas::ifs::IfsStore::shared(&root) else { return };
    let Some(path) = store.ensure_zone_file("common_mp") else { return };
    let before = std::fs::read(&path).unwrap();
    let key = export::find_key(&root).unwrap();
    let Ok(mut edit) = mapedit::MapEdit::open(&path, &key) else { return };
    if edit.source().models.is_empty() {
        return;
    }
    edit.checkpoint();
    edit.source_mut().models[0].origin[0] += 1.0;
    let out = std::env::temp_dir().join(format!("atlas_ifs_save_{}.ff", std::process::id()));
    edit.save(&out).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), before, "the cached zone is only read");
    let _ = std::fs::remove_file(&out);
}
