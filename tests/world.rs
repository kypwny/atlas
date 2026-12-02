//! Map geometry: the world asset of stock MW2 and CoDOL zones becomes a model with a surface per material,
//! and so do the worlds of Call of Duty 4, Modern Warfare 3 and NX1 zones via the schema walkers.

use atlas::zone::iw_world::{map_of_iw_file, map_of_nx1_file};
use atlas::zone::schema_walk::Game;
use atlas::zone::{Zone, export, stock, world};
use std::path::PathBuf;

fn env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from)
}

fn check(model: &atlas::model::Model, names: &[String]) -> (usize, usize) {
    assert_eq!(model.surfaces.len(), names.len());
    let (mut vertices, mut triangles) = (0, 0);
    for s in &model.surfaces {
        assert!(s.indices.iter().all(|&i| (i as usize) < s.vertices.len()));
        vertices += s.vertices.len();
        triangles += s.indices.len() / 3;
    }
    // a map has far more than a few thousand triangles and its bounds are a plausible size (game units, inches)
    let (lo, hi) = model.bounds().expect("bounds");
    let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0f32, f32::max);
    assert!(size > 500.0 && size < 1_000_000.0, "map extent {size}");
    (vertices, triangles)
}

#[test]
fn a_stock_map_becomes_a_model() {
    let Some(root) = env("CODOL_TEST_MW2") else { return };
    let path = root.join("zone/iw4x/x86/english/mp_rust.ff");
    if !path.exists() {
        return;
    }
    let (_, image) = stock::open(&std::fs::read(path).unwrap()).unwrap();
    let (model, names, textures) = stock::model_of_image(&image).expect("a world");
    assert_eq!(textures.len(), names.len());
    assert!(textures.iter().filter(|t| t.color.is_some()).count() * 2 > names.len(), "most materials name a colour image");
    let (v, t) = check(&model, &names);
    println!("mp_rust: {} materials, {v} vertices, {t} triangles", names.len());
    assert!(t > 100_000, "{t} triangles");
}

#[test]
fn a_codol_map_becomes_a_model() {
    for var in ["CODOL_TEST_GAME", "CODOL_TEST_319"] {
        let Some(root) = env(var) else { continue };
        let key = export::find_key(&root).unwrap();
        let mut found = 0;
        for path in export::zone_files(&root) {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if !name.starts_with("mp_") || name.ends_with("_load.ff") {
                continue;
            }
            let Ok(zone) = Zone::open(&path, &key) else { continue };
            if !zone.assets.iter().any(|a| a.asset_type == 21) {
                continue;
            }
            let Some((model, names, textures)) = world::model_of_zone(&zone) else { continue };
            assert_eq!(textures.len(), names.len());
            assert!(textures.iter().filter(|t| t.color.is_some()).count() * 2 > names.len(), "most materials name a colour image");
            let (v, t) = check(&model, &names);
            println!("{var} {name}: {} materials, {v} vertices, {t} triangles", names.len());
            found += 1;
            if found >= 3 {
                break;
            }
        }
        assert!(found > 0, "{var}: no map with a world");
    }
}

#[test]
fn the_codol_world_insert_decodes_on_every_map_that_has_one() {
    let Some(root) = env("CODOL_TEST_GAME") else { return };
    let key = export::find_key(&root).unwrap();
    let mut checked = 0;
    for path in export::zone_files(&root) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !name.starts_with("mp_") || name.contains("_load") || name.contains("_const") {
            continue;
        }
        let Ok(zone) = Zone::open(&path, &key) else { continue };
        let Some(a) = zone.assets.iter().find(|a| a.asset_type == 21) else { continue };
        let ins = world::world_insert(&zone.data[a.start..a.start + 1608]).unwrap_or_else(|| panic!("{name}: insert"));
        assert_eq!(ins.records.len(), ins.count as usize);
        // every record's seventh word is a distance-like value and its colour ends in 1.0
        assert!(ins.records.iter().all(|r| r[6].is_finite() && r[6].abs() < 100_000.0), "{name}: record distances {:?}", ins.records.iter().map(|r| r[6]).collect::<Vec<_>>());
        assert_eq!(ins.colour[3], 1.0, "{name}");
        checked += 1;
    }
    assert!(checked > 5, "{checked} maps");
}

/// A static model record: origin, a 3x3 rotation (rows are unit vectors) and a scale in front of the model pointer.
fn placement_ok(image: &[u8], at: usize) -> bool {
    let f = |i: usize| f32::from_le_bytes(image[at + 4 * i..at + 4 * i + 4].try_into().unwrap());
    let rows_unit = (0..3).all(|r| ((f(3 + 3 * r).powi(2) + f(4 + 3 * r).powi(2) + f(5 + 3 * r).powi(2)).sqrt() - 1.0).abs() < 0.02);
    rows_unit && f(12) > 0.0 && f(12) < 100.0 && (0..3).all(|i| f(i).is_finite() && f(i).abs() < 100_000.0)
}

#[test]
fn static_model_records_hold_placements() {
    let Some(root) = env("CODOL_TEST_MW2") else { return };
    let path = root.join("zone/iw4x/x86/english/mp_rust.ff");
    if !path.exists() {
        return;
    }
    let (_, image) = stock::open(&std::fs::read(path).unwrap()).unwrap();
    let p = stock::probe(&image, 334).unwrap();
    let w = p.world.unwrap();
    assert!(w.static_models.len() > 1000, "{}", w.static_models.len());
    assert!(w.static_models.iter().all(|(at, name)| name.is_some() && placement_ok(&image, *at)));
}

#[test]
fn codol_static_models_have_names_and_placements() {
    let Some(root) = env("CODOL_TEST_GAME") else { return };
    let key = export::find_key(&root).unwrap();
    let path = export::zone_files(&root).into_iter().find(|p| p.file_name().unwrap().to_string_lossy() == "mp_afghan.ff").unwrap();
    let zone = Zone::open(&path, &key).unwrap();
    let mut r = atlas::zone::replay::Replay::new(&zone).unwrap();
    for i in 0..zone.assets.len() {
        let _ = r.replay_asset(&zone, i);
    }
    let w = r.rec.world.take().unwrap();
    assert!(w.static_models.len() > 100, "{}", w.static_models.len());
    let named = w.static_models.iter().filter(|m| m.1.is_some()).count();
    assert!(named * 10 >= w.static_models.len() * 9, "{named} of {} named", w.static_models.len());
    assert!(w.static_models.iter().all(|(at, _)| placement_ok(&zone.data, *at)));
}

#[test]
fn a_cod4_map_becomes_a_model() {
    let Some(root) = env("CODOL_TEST_IW3") else { return };
    let path = root.join("zone/english/mp_crash.ff");
    if !path.exists() {
        return;
    }
    let Some((model, names, textures, _)) = map_of_iw_file(Game::Iw3, &path).unwrap() else { panic!("mp_crash.ff: no world") };
    assert_eq!(textures.len(), names.len());
    assert!(textures.iter().filter(|t| t.color.is_some()).count() * 2 > names.len(), "most materials name a colour image");
    let (v, t) = check(&model, &names);
    println!("mp_crash: {} materials, {v} vertices, {t} triangles", names.len());
    assert!(t > 10_000, "{t} triangles");
}

#[test]
fn an_mw3_map_becomes_a_model() {
    let Some(root) = env("CODOL_TEST_IW5") else { return };
    let path = root.join("zone/english/mp_alpha.ff");
    if !path.exists() {
        return;
    }
    let Some((model, names, textures, _)) = map_of_iw_file(Game::Iw5, &path).unwrap() else { panic!("mp_alpha.ff: no world") };
    assert_eq!(textures.len(), names.len());
    assert!(textures.iter().filter(|t| t.color.is_some()).count() * 2 > names.len(), "most materials name a colour image");
    let (v, t) = check(&model, &names);
    println!("mp_alpha: {} materials, {v} vertices, {t} triangles", names.len());
    assert!(t > 10_000, "{t} triangles");
}

#[test]
fn an_nx1_map_becomes_a_model() {
    let Some(root) = env("CODOL_TEST_NX1") else { return };
    let path = root.join("mp_nx_asylum_2.ff");
    if !path.exists() {
        return;
    }
    let Some((model, names, textures, _)) = map_of_nx1_file(&path).unwrap() else { panic!("mp_nx_asylum_2.ff: no world") };
    assert_eq!(textures.len(), names.len());
    assert!(textures.iter().filter(|t| t.color.is_some()).count() * 2 > names.len(), "most materials name a colour image");
    let (v, t) = check(&model, &names);
    println!("mp_nx_asylum_2: {} materials, {v} vertices, {t} triangles", names.len());
    assert!(t > 10_000, "{t} triangles");
}

#[test]
fn mw2_maps_load_via_schema_walker() {
    let paths = [
        r"D:\Games\mw2_game_files\zone\english\mp_afghan.ff",
        r"D:\Games\mw2_game_files\zone\english\mp_boneyard.ff",
        r"D:\Games\mw2_game_files\zone\dlc\mp_abandon.ff",
        r"D:\Games\mw2_game_files\zone\dlc\mp_alpha.ff",
        r"D:\Games\mw2_game_files\zone\english\af_caves.ff",
        r"D:\Games\mw2_game_files\zone\english\af_chase.ff",
    ];
    for p in paths {
        let path = PathBuf::from(p);
        if !path.is_file() {
            continue;
        }
        let Some((model, names, textures, lights)) = map_of_iw_file(Game::Iw4, &path).unwrap() else {
            panic!("{p}: no world");
        };
        assert_eq!(textures.len(), names.len());
        let tex_n = textures.iter().filter(|t| t.color.is_some()).count();
        assert!(tex_n * 2 > names.len(), "{p}: only {tex_n}/{} textured", names.len());
        let (v, t) = check(&model, &names);
        println!("MW2 {}: {} mats ({tex_n} tex), {v} verts, {t} tris, sun={}, pri={}", path.file_name().unwrap().to_string_lossy(), names.len(), lights.sun().is_some(), lights.primary.len());
        assert!(t > 10_000, "{p}: {t} tris");
    }
}

#[test]
fn mw3_x86_maps_load_via_schema_walker() {
    let paths = [
        r"D:\SteamLibrary\steamapps\common\Call of Duty Modern Warfare 3\zone\english\mp_alpha.ff",
        r"D:\SteamLibrary\steamapps\common\Call of Duty Modern Warfare 3\zone\english\mp_bootleg.ff",
        r"D:\SteamLibrary\steamapps\common\Call of Duty Modern Warfare 3\zone\english\mp_bravo.ff",
        r"D:\SteamLibrary\steamapps\common\Call of Duty Modern Warfare 3\zone\dlc\mp_boardwalk.ff",
        r"D:\SteamLibrary\steamapps\common\Call of Duty Modern Warfare 3\zone\dlc\mp_cement.ff",
        r"D:\SteamLibrary\steamapps\common\Call of Duty Modern Warfare 3\zone\dlc\dam_specops.ff",
    ];
    for p in paths {
        let path = PathBuf::from(p);
        if !path.is_file() {
            continue;
        }
        let Some((model, names, textures, lights)) = map_of_iw_file(Game::Iw5, &path).unwrap() else {
            panic!("{p}: no world");
        };
        assert_eq!(textures.len(), names.len());
        let tex_n = textures.iter().filter(|t| t.color.is_some()).count();
        assert!(tex_n * 2 > names.len(), "{p}: only {tex_n}/{} textured", names.len());
        let (v, t) = check(&model, &names);
        println!("MW3 {}: {} mats ({tex_n} tex), {v} verts, {t} tris, sun={}, pri={}", path.file_name().unwrap().to_string_lossy(), names.len(), lights.sun().is_some(), lights.primary.len());
        assert!(t > 10_000, "{p}: {t} tris");
    }
}

#[test]
fn bo2_maps_load_textures_states_and_render() {
    use atlas::export::t6::ImageStore;
    use atlas::viewer::{Atmosphere, Camera, Cull, Shading, Viewer};
    use atlas::zone::t6_world::map_data_of_t6_file;
    use std::collections::HashSet;

    let root = PathBuf::from(r"D:\SteamLibrary\steamapps\common\Call of Duty Black Ops II\zone\all");
    if !root.is_dir() {
        return;
    }
    let store = ImageStore::open(&[root.clone()]);
    let shot_dir = std::env::var_os("ATLAS_SAVE_BO2_SHOT").map(PathBuf::from);
    let maps = ["mp_bridge.ff", "mp_carrier.ff", "mp_castaway.ff", "zm_buried.ff", "afghanistan.ff"];
    let mut viewer = Viewer::headless().ok();

    for name in maps {
        let path = root.join(name);
        if !path.is_file() {
            continue;
        }
        let t0 = std::time::Instant::now();
        let data = map_data_of_t6_file(&path, true, 0).expect("t6 load").0.expect("t6 world");
        let load_ms = t0.elapsed().as_millis();
        // Compute robust playable bounds (2nd..98th percentile of vertices) so giant river/vista planes don't blow out framing
        let (mut xs, mut ys, mut zs) = (Vec::new(), Vec::new(), Vec::new());
        for s in &data.model.surfaces {
            let step = (s.vertices.len() / 256).max(1);
            for vx in s.vertices.iter().step_by(step) {
                if vx.pos.iter().all(|c| c.is_finite()) {
                    xs.push(vx.pos[0]);
                    ys.push(vx.pos[1]);
                    zs.push(vx.pos[2]);
                }
            }
        }
        xs.sort_by(f32::total_cmp);
        ys.sort_by(f32::total_cmp);
        zs.sort_by(f32::total_cmp);
        let pct = |v: &[f32], p: f32| v[((v.len() - 1) as f32 * p) as usize];
        let w_lo = [pct(&xs, 0.02), pct(&ys, 0.02), pct(&zs, 0.02)];
        let w_hi = [pct(&xs, 0.98), pct(&ys, 0.98), pct(&zs, 0.98)];
        let world_ext = (0..3).map(|a| w_hi[a] - w_lo[a]).fold(0.0f32, f32::max);
        println!("  {name} playable bounds (2..98%): {w_lo:?} .. {w_hi:?} (ext={world_ext:.0})");
        assert!(world_ext > 500.0 && world_ext < 200_000.0, "{name} playable extent {world_ext}");
        let v: usize = data.model.surfaces.iter().map(|s| s.vertices.len()).sum();
        let t: usize = data.model.surfaces.iter().map(|s| s.indices.len() / 3).sum();
        assert_eq!(data.textures.len(), data.names.len());
        assert_eq!(data.states.len(), data.names.len());
        assert_eq!(data.env.len(), data.names.len());

        let alpha_test = data.states.iter().filter(|s| s.is_some_and(|st| st.alpha_test != 0)).count();
        let blended = data.states.iter().filter(|s| s.is_some_and(|st| st.blended())).count();
        let double_sided = data.states.iter().filter(|s| s.is_some_and(|st| st.cull == 1)).count();
        let env_count = data.env.iter().filter(|e| e.is_some()).count();

        let mut wanted = HashSet::new();
        for tex in &data.textures {
            for img in [tex.color.as_deref(), tex.normal.as_deref(), tex.spec.as_deref()].into_iter().flatten() {
                wanted.insert(img.to_ascii_lowercase());
            }
        }
        let mut with_hash = 0usize;
        let mut decoded = 0usize;
        for w in &wanted {
            let clean = w.strip_prefix(',').unwrap_or(w);
            if let Some(&h) = data.image_hashes.get(clean) {
                with_hash += 1;
                if store.tex_image(h).is_ok() {
                    decoded += 1;
                }
            }
        }
        println!(
            "BO2 {name} ({load_ms}ms): world={} static={} mats, {v} verts, {t} tris | states: alpha={alpha_test} blend={blended} 2sided={double_sided} env={env_count} | tex: {decoded}/{with_hash} (of {} unique) | sky={:?} atm={:?}",
            data.world_surfaces,
            data.names.len() - data.world_surfaces,
            wanted.len(),
            data.skybox_name,
            data.atmosphere,
        );
        assert!(data.names.len() > data.world_surfaces, "{name}: expected static model surfaces");
        assert!(decoded * 2 > wanted.len(), "{name}: low IPAK texture hit rate {decoded}/{}", wanted.len());
        assert!(alpha_test + blended > 0, "{name}: expected decoded material alpha/blend states");

        if let Some(ref mut vw) = viewer {
            if name == "mp_bridge.ff" || name == "mp_carrier.ff" || name == "zm_buried.ff" {
                let t_up = std::time::Instant::now();
                for w in &wanted {
                    let clean = w.strip_prefix(',').unwrap_or(w);
                    if let Some(&h) = data.image_hashes.get(clean) {
                        if let Ok(img) = store.tex_image(h) {
                            vw.upload_texture(w, &img);
                        }
                    }
                }
                let atm = data.lights.sun().map(|s| {
                    data.atmosphere.map(|a| a.to_viewer(s.direction, s.color, world_ext)).unwrap_or(Atmosphere {
                        sun_dir: s.direction,
                        sun_color: [1.0, 0.96, 0.90],
                        sky_color: [0.14, 0.26, 0.48],
                        fog_color: [0.24, 0.30, 0.38],
                        fog_start: 1200.0,
                        fog_dist: (world_ext * 1.5).max(8000.0),
                        fog_opacity: 0.36,
                    })
                });
                vw.set_model(Some(&data.model), &data.textures, &data.states, &data.env);
                vw.set_atmosphere(atm);
                vw.set_features(true, true);
                let visible: Vec<bool> = data
                    .names
                    .iter()
                    .map(|n| {
                        let l = n.to_ascii_lowercase();
                        !["sky", "shadow", "caulk", "nodraw", "occluder", "portal", "clip", "trigger", "collision", "hint", "mantle", "volume"]
                            .iter()
                            .any(|k| l.contains(k))
                    })
                    .collect();

                let mut cam = Camera::default();
                cam.fit(w_lo, w_hi);
                // Closer overview angle
                cam.dist *= 0.45;
                cam.pitch = 0.42;
                vw.render((1280, 720), &cam, Shading::Textured, Cull::Material, false, &visible);
                let up_ms = t_up.elapsed().as_millis();
                let (w, h, rgba) = vw.read_back().expect("readback");
                assert_eq!((w, h), (1280, 720));
                let non_bg = rgba.chunks_exact(4).filter(|p| p[0] != 23 || p[1] != 23 || p[2] != 26).count();
                println!("  rendered {name} overview in {up_ms}ms: {non_bg}/{} non-bg pixels", (w * h) as usize);
                assert!(non_bg > 50_000, "{name}: rendered frame mostly blank");

                if let Some(dir) = &shot_dir {
                    std::fs::create_dir_all(dir).ok();
                    let stem = name.trim_end_matches(".ff");
                    image::save_buffer(dir.join(format!("{stem}_overview.png")), &rgba, w, h, image::ColorType::Rgba8).unwrap();
                    // Street-level close-up inside the map
                    cam.dist *= 0.28;
                    cam.pitch = 0.16;
                    cam.yaw = -0.35;
                    vw.render((1280, 720), &cam, Shading::Textured, Cull::Material, false, &visible);
                    let (w2, h2, rgba2) = vw.read_back().expect("readback closeup");
                    image::save_buffer(dir.join(format!("{stem}_closeup.png")), &rgba2, w2, h2, image::ColorType::Rgba8).unwrap();
                }
            }
        }
    }
}

#[test]
fn nuketown_places_brush_models_and_renders() {
    use atlas::export::t6::ImageStore;
    use atlas::viewer::{Atmosphere, Camera, Cull, Shading, Viewer};
    use atlas::zone::t6_world::map_data_of_t6_file;
    use std::collections::HashSet;

    let root = PathBuf::from(r"D:\SteamLibrary\steamapps\common\Call of Duty Black Ops II\zone\all");
    let path = root.join("mp_nuketown_2020.ff");
    if !path.is_file() {
        return;
    }
    let data = map_data_of_t6_file(&path, true, 0).expect("load nuketown").0.expect("nuketown world");
    // Verify the Nuketown cars (`veh_t6_nuketown_2020_car01_whole` / `car02_whole` from MapEnts) are placed with geometry.
    let car_tris: usize = data
        .model
        .surfaces
        .iter()
        .zip(&data.names)
        .filter(|(_, n)| {
            let l = n.to_ascii_lowercase();
            l.contains("nuketown_2020_car") || l.contains("nt_2020_car")
        })
        .map(|(s, _)| s.indices.len() / 3)
        .sum();
    assert!(car_tris > 1_000, "expected Nuketown car triangles, got {car_tris}");
    // Verify the living-room rug / display-glass brush models are NOT dumped at world origin (0, 0, 0) inside the bus.
    let at_origin = data
        .model
        .surfaces
        .iter()
        .zip(&data.names)
        .filter(|(_, n)| {
            let l = n.to_ascii_lowercase();
            l.contains("rug") || l.contains("carpet")
        })
        .flat_map(|(s, _)| s.vertices.iter())
        .filter(|v| v.pos[0].abs() < 120.0 && v.pos[1].abs() < 120.0 && v.pos[2].abs() < 120.0)
        .count();
    assert_eq!(at_origin, 0, "rug/carpet brush model vertices should not sit at world origin inside the bus");

    let Some(mut vw) = Viewer::headless().ok() else { return };
    let store = ImageStore::open(&[root]);
    let mut wanted = HashSet::new();
    for tex in &data.textures {
        for img in [tex.color.as_deref(), tex.normal.as_deref(), tex.spec.as_deref()].into_iter().flatten() {
            wanted.insert(img.to_ascii_lowercase());
        }
    }
    let mut loaded = 0usize;
    for w in &wanted {
        let clean = w.strip_prefix(',').unwrap_or(w);
        if let Some(&h) = data.image_hashes.get(clean) {
            if let Ok(img) = store.tex_image(h) {
                vw.upload_texture(w, &img);
                loaded += 1;
            }
        }
    }
    println!("Nuketown: {} mats, {loaded}/{} textures", data.names.len(), wanted.len());
    assert!(loaded * 2 > wanted.len(), "low nuketown texture hit rate {loaded}/{}", wanted.len());

    let atm = data.lights.sun().map(|s| {
        data.atmosphere.map(|a| a.to_viewer(s.direction, s.color, 4000.0)).unwrap_or(Atmosphere {
            sun_dir: s.direction,
            sun_color: [1.0, 0.96, 0.90],
            sky_color: [0.14, 0.26, 0.48],
            fog_color: [0.24, 0.30, 0.38],
            fog_start: 1200.0,
            fog_dist: 8000.0,
            fog_opacity: 0.36,
        })
    });
    vw.set_model(Some(&data.model), &data.textures, &data.states, &data.env);
    vw.set_atmosphere(atm);
    vw.set_features(true, true);
    let visible: Vec<bool> = data
        .names
        .iter()
        .map(|n| {
            let l = n.to_ascii_lowercase();
            !["sky", "shadow", "caulk", "nodraw", "occluder", "portal", "clip", "trigger", "collision", "hint", "mantle", "volume"]
                .iter()
                .any(|k| l.contains(k))
        })
        .collect();

    if let Some(dir) = std::env::var_os("ATLAS_SAVE_BO2_SHOT").map(PathBuf::from) {
        std::fs::create_dir_all(&dir).ok();
        // View matching the Nuketown center bus + truck + blue house
        let mut cam = Camera { target: glam::Vec3::new(80.0, 220.0, 40.0), radius: 1200.0, dist: 520.0, yaw: -2.45, pitch: 0.52 };
        vw.render((1280, 720), &cam, Shading::Textured, Cull::Material, false, &visible);
        let (w, h, rgba) = vw.read_back().expect("readback bus");
        image::save_buffer(dir.join("nuketown_bus.png"), &rgba, w, h, image::ColorType::Rgba8).unwrap();

        cam.target = glam::Vec3::new(0.0, 260.0, 40.0);
        cam.dist = 1500.0;
        cam.yaw = -1.55;
        cam.pitch = 0.62;
        vw.render((1280, 720), &cam, Shading::Textured, Cull::Material, false, &visible);
        let (w2, h2, rgba2) = vw.read_back().expect("readback overview");
        image::save_buffer(dir.join("nuketown_overview.png"), &rgba2, w2, h2, image::ColorType::Rgba8).unwrap();
    }
}
