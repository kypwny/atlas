//! The editor layers of every 3.19 map zone: every layer builds, indices stay in range, no coordinate is NaN, and the solid
//! collision, static model and entity layers are not empty.
use atlas::zone::{Zone, export, mapscene, mapsrc};
use std::path::PathBuf;

#[test]
fn every_map_has_drawable_editor_layers() {
    let Some(root) = std::env::var_os("CODOL_TEST_319").map(PathBuf::from) else { return };
    let key = export::find_key(&root).unwrap();
    let mut maps = 0;
    for path in export::zone_files(&root) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !name.starts_with("mp_") || name.ends_with("_load.ff") || name.ends_with("_const.ff") || name == "mp_playlists.ff" {
            continue;
        }
        let z = Zone::open(&path, &key).unwrap();
        let m = mapsrc::read(&z, &name).unwrap();
        let layers = mapscene::layers(&m, &atlas::theme::MarkerColors::default());
        let by = |n: &str| layers.iter().find(|l| l.name == n).unwrap_or_else(|| panic!("{name}: no layer {n}"));
        for l in &layers {
            let s = &l.surface;
            assert!(s.indices.iter().all(|&i| (i as usize) < s.vertices.len()), "{name}: {} has an index out of range", l.name);
            assert!(s.indices.len() % 3 == 0, "{name}: {}", l.name);
            assert!(s.vertices.iter().all(|v| v.pos.iter().all(|c| c.is_finite())), "{name}: {} has a non-finite vertex", l.name);
        }
        assert!(!by("collision: world brushes").surface.indices.is_empty(), "{name}: no solid brushes drawn");
        assert!(!by("static models").surface.indices.is_empty(), "{name}: no static model boxes");
        assert!(layers.iter().filter(|l| l.name.starts_with("entities")).any(|l| !l.surface.indices.is_empty()), "{name}: no entity markers");
        maps += 1;
    }
    assert!(maps > 30, "{maps} maps");
}

#[test]
fn marker_colours_come_from_the_theme_and_the_per_class_overrides() {
    let mut colors = atlas::theme::MarkerColors::default();
    colors.static_model = [255, 0, 255, 255];
    colors.entity_radius = 20.0;
    colors.entity_class.insert("trigger_multiple".into(), [1, 2, 3, 255]);
    let origin = |v: f64| mapsrc::Entity { keys: vec![("origin".into(), format!("{v} {v} {v}")), ("classname".into(), "info_player_start".into())] };
    let entity = mapsrc::Entity {
        keys: vec![("origin".into(), "64 64 64".into()), ("classname".into(), "trigger_multiple".into())],
    };
    let source = mapsrc::MapSource {
        name: "colour test".into(),
        entities: vec![origin(0.0), origin(128.0), entity],
        models: vec![mapsrc::StaticModel { name: "x".into(), origin: [32.0, 32.0, 32.0], axis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], angles: [0.0; 3], scale: 1.0 }],
        ..Default::default()
    };
    let layers = mapscene::layers(&source, &colors);
    let statics = layers.iter().find(|l| l.name == "static models").unwrap();
    assert!(!statics.surface.vertices.is_empty());
    assert!(statics.surface.vertices.iter().all(|v| v.color == [255, 0, 255, 255]), "the static model boxes take the theme's colour");
    let spawns = layers.iter().find(|l| l.name == "entities: spawns").unwrap();
    assert!(!spawns.surface.vertices.is_empty());
    assert!(spawns.surface.vertices.iter().all(|v| v.color == colors.entity_spawn), "spawn markers take the group colour");
    let other = layers.iter().find(|l| l.name == "entities: other").unwrap();
    assert!(other.surface.vertices.iter().all(|v| v.color == [1, 2, 3, 255]), "an exact classname override wins");
    // the radius the theme names is what the marker bounds use
    let (lo, hi) = mapscene::object_bounds(&source, mapscene::Object::Entity(0), &colors).unwrap();
    assert_eq!((lo, hi), ([-20.0; 3], [20.0; 3]));
    let (_, sm) = mapscene::object_bounds(&source, mapscene::Object::Static(0), &colors).unwrap();
    assert_eq!(sm, [42.0; 3]);
}
