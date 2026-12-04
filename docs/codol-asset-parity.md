# CoDOL asset-type parity

What Atlas's browsing/export walker (`src/zone/replay*.rs`) and the conversion schema (`src/zone/convert_codol.rs`) do for
every CoDOL zone asset type, measured 2026-12-04 against the reference dispatch in
`r1xo-server/src/codol/assets/codol_load_blocks.c` (`CODOL_ReplayZoneAsset`).

- **walker** is the replay loader Atlas uses for browsing, export, models, images, sounds, weapons and menus.
- **schema** is the `READ` set of the CoDOL→IW4 conversion schema. Types not in `READ` are stepped over by their directory
  extent by the conversion engine (`extents: true`), preserved as opaque records.
- "extent-skipped" means no layout is modeled and the directory extent is authoritative. The walk still checks that the record
  fits, so a truncated record fails instead of being accepted.

| Type | CoDOL asset | Reference loader (3.19) | Atlas walker | Conversion schema | Status |
|---:|---|---|---|---|---|
| 0 | physpreset | `replay_preset_asset` | `Kind::Preset` | yes | covered |
| 1 | physics map | `replay_physics_map_asset` | `Kind::PhysMap` | yes | covered |
| 2 | xanim | `replay_animation` | `animation` | yes | covered |
| 3 | xmodelsurfs | `replay_surfaces` | `Kind::Surfs` | no | walker covered; converted through its model |
| 4 | xmodel | `replay_model` | `Kind::Model` | yes | covered |
| 5 | material | `replay_material` | `Kind::Material` | yes | covered |
| 6, 7 | pixel/vertex shader | `replay_shader_asset` | `Kind::Shader` | yes | covered |
| 8 | shader declaration | `replay_declaration_asset` | `Kind::Declaration` | yes | covered |
| 9 | techset | `replay_technique_set` | `Kind::TechSet` | yes | covered |
| 10 | image | `replay_image` | `Kind::Image` | yes | covered |
| 11 | sound alias | `replay_sound_alias` | `Kind::SoundAlias` | yes | covered |
| 12 | sound curve | `replay_sound_curve` | `Kind::SoundCurve` | yes | covered |
| 13 | loaded sound | `replay_loaded_sound` | `Kind::LoadedSound` | yes | covered |
| 14 | collision (1.1.1.13) | `replay_collision` | — | no | QA/3.19 records carry no payload (checked); 1.1.1.13 out of scope |
| 15 | clip map | `replay_collision_qa` / `replay_collision` | `collision_qa` / `stock_clip_map` | yes | covered |
| 16 | common world (com_map) | `replay_common_world` | `common_world` | yes | covered |
| 17 | glass map | none (QA) | zero-payload check | no | extent-skipped (QA records are empty) |
| 18 | game world mp | `replay_game_world_mp` (non-QA) | stock world walkers; QA zero-payload check | no | extent-skipped for 3.19 |
| 19 | map ents | `replay_addon_map_entities` (QA) / `replay_map_entities` | `addon_map_entities` (44/36/52-byte header detection) | no | walker covered; written by the map editor |
| 20 | effect world (fx_map) | `replay_effect_world` | `effect_world` | yes | covered |
| 21 | world (gfx_map) | `replay_world` | `world` | yes | covered |
| 22 | light definition | `replay_light_definition` | `light_definition` | yes | covered |
| 23 | ui_map | none | zero-payload check | no | extent-skipped (zero payload) |
| 24 | font | `replay_font` | `font` | yes | covered |
| 25 | menu list | `replay_menu_list` | `menu_list` | no | walker covered |
| 26 | menu | `replay_menu` | `Kind::Menu` | no | walker covered |
| 27 | localize | `replay_localize` | `localize` | yes | covered |
| 28 | weapon | `replay_weapon` (QA/461 branches) | `Kind::Weapon` | no | walker covered |
| 29 | sound driver globals | none | zero-payload check | no | extent-skipped (zero payload) |
| 30 | fx | `replay_effect` | `Kind::Effect` | yes | covered |
| 31 | impact table | `replay_impact_table` | `impact_table` (35 QA / 39 for 3.19) | yes | covered |
| 32, 33, 34, 35 | aitype, mptype, character, xmodelalias | none | zero-payload check | no | extent-skipped (zero payload) |
| 36 | rawfile | `replay_rawfile` | `rawfile` | yes | covered |
| 37 | string table | `replay_string_table` | `string_table` | yes | covered |
| 38 | leaderboard | `replay_leaderboard` | `leaderboard` | no | walker covered |
| 39 | structured data | `replay_structured_data` | `structured_data` | no | walker covered |
| 40 | tracer | `replay_tracer` | `Kind::Tracer` | yes | covered |
| 41 | vehicle | `replay_vehicle` | `vehicle` | no | walker covered |
| 42 | addon map ents | `replay_addon_map_entities` | `addon_map_entities` + `src/zone/addon.rs` | no | walker covered; read-only in the editor |
| 43 | weapon attachment | `replay_weapon_attachment` (QA 39/42/43 vs 3.19 40/41/43/44 string types) | `weapon_attachment` (branch added) | no | covered |
| 44 | net const strings | `replay_net_const_strings` | `net_const_strings` + `src/zone/ncs.rs` | no | walker covered; pools merged on 3.19 conversion |
| 45 | marketplace data | none in the reference replay; parsed outside it | `marketplace_data`: extent-skipped | no | extent-skipped (opaque UI/marketplace blob) |

## Audit

`atlas --zoneaudit GAME_FOLDER` walks every zone `zone_files` finds, logs the first asset that stops a walk as
`zone: asset N type T extent E: reason at POS`, and prints a per-type table. Every asset must end at its directory extent and the
walk must finish at the end of the image.
