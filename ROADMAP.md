# Atlas roadmap

Where Atlas is going after v0.6.0. Phases are ordered; each major phase gates the next (Phase 1B can run in parallel once 1A lands). Status key: `[x]` done, `[/]` in progress, `[ ]` planned.

Atlas is GPL-3.0-only. Editor designs follow [NetRadiant](https://gitlab.com/xonotic/netradiant), [TrenchBroom](https://github.com/TrenchBroom/TrenchBroom), [Blender](https://projects.blender.org/blender/blender), [IW4Studio](https://github.com/jacob-schroeder/IW4Studio), and [iw3xo-radiant](https://github.com/xoxor4d/iw3xo-radiant) as **design references**, and [x64-zt](https://github.com/auroramod/x64-zt) (GPL-3.0) as a **zone/collision/validation backend reference**; code is only ported where the per-file licence allows it (see `ATTRIBUTION.md`). Nothing Atlas converts or writes has been tried in a retail game unless a phase says so.

## Shipped (v0.6.0)

- [x] Browsers for images, materials, sounds, models, animations, weapons, effects and maps across CoD4 to Infinite Warfare and Call of Duty Online (including 3.19 `.ifs`).
- [x] Export to Cast, glTF, OBJ, SEModel, SEAnim, XMODEL_EXPORT and XANIM_EXPORT; weapon bundles.
- [x] Zone unpack and rebuild (CoD Online, Black Ops II); zone conversion between CoD4, MW2, MW3 and CoD Online; map export packages.
- [x] Effects tab with playback (iw3xo-radiant step 1) and the model browser (step 2).
- [x] CoD Online map-view editing (step 3): picking, Move/Rotate/Scale gizmo, snapping, static model and entity add/delete, undo/redo, save back to a zone. See [docs/map-editing-v0.6.md](docs/map-editing-v0.6.md).
- [x] Theme engine, INI settings, icon font, configurable tabs, lists and layout.

## Phase 1A — UI/UX consolidation, module split & Project/Workspace model `[/]` (next — gates Phase 2)

Goal: Atlas has a clean, reusable UI foundation *and* an SDK Project/Workspace model *before* the map editor, linker, and porting workbench land on top of it, without blocking Phase 2 on non-essential polish.

Current surface: nine tabs (Images, Models, Animations, Weapons, Maps, Materials, Sounds, Effects, Data) plus the Games window. Updated 2026-12-20 audit: `src/` = 101,951 LOC (before simplification); strict Clippy/anti-panic lints configured in `Cargo.toml` + `clippy.toml`; CoDOL 3.19 (v461) is now the explicit default across conversion, project init, and weapon attribute decoding.

- [x] **OS-agnostic platform layer & lint guardrails.** `src/platform.rs` centralizes path normalization, safe joins, case-insensitive asset resolution, and OS desktop reveal; `winresource` moved to `[target.'cfg(windows)'.build-dependencies]`; strict `[lints.rust]`/`[lints.clippy]` + `clippy.toml` enforce panic-free, exhaustive-match guardrails.
- [x] **Zero-panic zone cursor primitive.** `src/zone/cursor.rs` provides bounds-checked `BinView`, `ZoneOffset`, and `align_up` helpers; `zone::u32_at`/`u16_at` are now non-panicking.
- [x] **Shared empty-state helper.** `assetlist::empty_folder_state` replaces all 6 raw `"Open a game folder first."` fallbacks across tabs.

- [x] **Project & Workspace model.** `atlas-project.ini` workspace (`src/project.rs`) with standard folders (`maps/`, `zone_source/`, `raw/`, `ported/`, `build/`), target game/build (`codol-3.19` / `codol-qa` first), read-only base and porting-source installs, build targets, CLI (`--project init|info|check|add-source|add-target|build`), and GUI Project Workspace window (`src/app/projectui.rs`) with recent projects in `atlas.ini`.
- [/] **Reference study.** Review focused professional tools (Blender, TrenchBroom, Unreal, VS Code — already started in `.local/ui-references/`, untracked) for concise UI patterns and record adopted decisions (one line each) under "Design references" in `docs/ui-guidelines.md`. Patterns only; screenshots are never committed or shipped.
- [ ] **Audit.** Screenshot and inventory every tab, panel, dialog, shortcut and setting. Record inconsistencies in layout, spacing, iconography, terminology, empty/loading/error states, keyboard handling and theme coverage (all four shipped themes).
- [x] **Consolidation proposal.** Signed-off 5-Workspace SDK layout replacing the 9 flat tabs + detached Project pop-out window: **`1. Library`** (multi-install browser: `Images`, `Materials`, `Models`, `Animations`, `Data`/`Scripts & Tables`), **`2. World`** (`Maps` + Radiant Map Editor + Map Porter + Walk Sim), **`3. Weapons`** (`Weapons` viewmodel/rig/porting studio), **`4. FX & Audio`** (`Effects` 3D stage + `Sounds` mixer/aliases), and **`5. Build & Zone`** (docked Project targets, transitive Porting Closure, Techset Remapper, Fastfile Unlinker/Linker & `ZoneDiff`), plus a collapsible **`Ctrl+\`` Bottom Drawer** (`Problems`, `Port Queue`, `Zone Diff`, `Log`).
- [ ] **Shared building blocks.** One asset-list component (search, sort, filters), one preview/inspector pattern, one progress/busy pattern, one export dialog. Replace the per-tab copies.
- [x] **Design system.** Strict 4-zone shell, 4px grid, typography, theme/icon rules, non-blocking UI gates, and merge checklist documented in [docs/ui-guidelines.md](docs/ui-guidelines.md).
- [ ] **Structure.** Split the oversized modules (`mapview`, `soundtab`, `app`) into focused files as the shared components land, so the editor and porting workbench can reuse the viewport and inspector code.

Exit criteria: project workspaces initialize, validate and round-trip cleanly from CLI and library code; no tab keeps a private copy of a shared component; all themes pass a visual review; `mapview`/`soundtab`/`app` are split cleanly for editor reuse.

## Phase 1B — App-wide UX polish `[ ]` (parallel / post-1A)

Non-blocking quality-of-life pass that can run after 1A or alongside Phase 2.

- [ ] **Interaction pass.** Command palette / global search, saved searches, documented keymap + keymap editor, searchable settings, remembered per-tab state, drag-and-drop everywhere a folder or file is accepted, accessibility basics (focus order, contrast in high-contrast themes).
- [ ] **Docs and screenshots.** Refresh the README gallery and usage sections from the new UI.

## Phase 2 — CoDOL SDK core & Map Editor foundation `[ ]`

Builds on the Phase 1A project model, viewport, inspector and list components. Vertical-slices Call of Duty Online (3.19 and QA) end-to-end so every SDK abstraction is proven against a real target before fanning out to other titles.

- [/] **Canonical IR & `TargetBackend` contract.** `TargetBackend` trait, `Capabilities`, `PreSaveReport`, and `ZoneDiff` landed in `src/zone/backend.rs` with `CodolBackend` (3.19 / QA) validating `AddonMapEnts` (type 42), `NetConstStrings` (type 44), and map sources; other title backends follow in Phase 5.
- [x] **CoDOL Zone Linker & standalone `mod.ff` / usermap compiler.** Manifest parser (`ZoneManifest` with recursive `>include`), `ZoneBuilder::new_empty(VERSION_319)` empty-zone synthesizer with script-string interning, Tier-1 (`RawFile`, `LocalizeEntry`, `StringTable`, `GfxImage`, `Material`, `AddonMapEnts`, `NetConstStrings`) and Tier-2 (`XModel`+`XModelSurfs`, `XAnimParts`, `WeaponDef` v461 4,124 B, `WeaponAttachment`, `FxEffectDef`, `SoundAliasList`/`LoadedSound`) serializers, transitive dependency closure (`--project check-closure`), hybrid `.d3dbsp`/`.map` -> CoDOL v461 custom usermap triplet packaging (`mp_<map>.ff`, `_load.ff`, `_const.ff`), and background-threaded `Build & Zone` GUI + CLI parity. *Verified via `Replay` round-trip (0 dangling) and `CodolBackend::validate_zone`; live `r1xo` client boot remains assumed until tested in-game.*
- [/] **Editor document IR, `.map` round trip, and pre-save validator.** Pre-save integrity checks (`validate_map_source`) are live in `MapEdit::validate()` and the Map View inspector (`Check` button + save-blocking error gate in `src/app/mapview.rs`). Engine-agnostic `MapDocument` IR and lossless Radiant `.map` round-trip remain.
- [ ] **Editor workspace.** A dedicated Map Editor workspace (not a tab inside Maps): viewport(s), outliner, inspector, layers and a tool palette.
- [x] **Mesh/model painter** (iw3xo-radiant step 4): deterministic Rapier-raycast scatter painter (`src/zone/scatter.rs`) with radius, min spacing, yaw/scale jitter, surface-normal alignment, and single-checkpoint undo strokes. *Unit-tested; viewport brush gesture UI pending.*
- [x] **Rapier physics** (iw3xo-radiant step 5): `rapier3d` collision world (`src/physics.rs`) cached lazily on `MapView` (`ensure_collision` / `invalidate_collision`), surface-aware friction/restitution, debug wireframe overlay, `Drop to ground` action, and real surface bounce/collision in `src/fx/sim.rs`. *Unit-tested; in-game verification pending.*
- [x] **Simulation, spatial validation & GSC static tooling (Tier 1 & Tier 2):**
  - Notetrack-driven animation dispatch, root-motion delta, animation blending, and bone-tag inspection (`src/pose.rs`, `src/app/animtab.rs`).
  - Static gameplay & spatial validators (`src/zone/spatial.rs`): clip/trigger classification, `target`↔`targetname` wiring & dangling-link checks, spawn capsule clearance, opposing spawn sightlines, and jump/mantle height-delta classification.
  - Live 3D viewport overlays in `MapView`: collision wireframe, `target`↔`targetname` wiring lines, `NavGraph` links & A* path, kinematic `TriggerPreview` movers, and spatial audio emitter markers.
  - Spatial audio emitter preview with camera-relative distance attenuation (`src/audio_spatial.rs`).
  - AI pathnode navigation graph with island detection and A* path test (`src/zone/spatial.rs`, Map Editor inspector).
  - Non-destructive kinematic trigger stepper (`TriggerPreview`) with Play/Pause/Reset controls.
  - Pure-Rust recursive-descent GSC AST parser, semantic/dialect linter & zone asset-reference validator (`src/gsc.rs`, `atlas --project lint-gsc [DIR]`). No GSCVM runtime or gameplay simulation is included.
- [x] **CSG, Ortho & ClipTree rebuild primitives (`src/zone/csg.rs`):** `OrthoPlane` (`XY`/`XZ`/`YZ`) projection/snapping, brush creation, plane clipping, `hollow_brush`, `subtract_brush`, and `rebuild_and_check_colltree` verified via `colltree::Tree::check()`. *Unit-tested; full interactive 2D ortho UI & `.d3dbsp`/`GfxWorld` writer remain pending.*
- [x] **Weapon Workbench & In-Game Viewmodel Simulator (CoDOL v461).** `src/weapon_def.rs`, `src/app/weapontab.rs`, and `src/app/weapon_inspector.rs` replace the text-only weapon tab with a Vulkan 3D viewmodel simulator, selectable viewhands, unlocked XAnim browser/slot associator, procedural zero-asset 3D backdrops (`RangeGridRoom`, `StudioCyclorama`, `ClearDark`), real 4,124-byte CoDOL v461 attribute decoding (`weapon_fields.tsv` with `VERIFIED`/`PARTIAL`/`UNMAPPED` provenance), fire/burst/reload/ADS/recoil/headshake simulation, bone/part-mechanics inspector, JSON rig profiles (`atlas-weapon-profile-v1`), and headless CLI parity (`--weaponinfo [--json]`, `--renderweapon`). See [docs/blender-llm-workflow.md](docs/blender-llm-workflow.md).
- [x] **3D Map Preview & Multi-Renderer Overhaul (v0.6.1).** `src/d3d9.rs`, `src/d3d11.rs`, `src/render_scene.rs`, `src/map_fx.rs`, `src/viewer.rs`, and `src/app/mapview.rs` add selectable hardware renderers (`Direct3D 9`, `Direct3D 11`, and `wgpu`, with runtime `dxvk-native` Vulkan translation on Linux), precompiled SM3.0/SM4.0 game-client shaders (baked lightmaps, multi-layer `*` terrain blending, animated water, dynamic omni/spot/hero lights, CoDOL static models), live in-map `createfx`/`MapEnts` FX playback, `atlas --renderworld`, byte-exact BO2/multi-title runtime & delay block walking (`191/191` T6 zones verified), lock-free positional `.ipak` reads, and zero-stall virtual IIPS `.ifs` zone/texture streaming (`CameraPreset`, `Z = 0` grid, studio sky, FOV, triad gizmo, and `ms · draws` HUD included).
- [/] **Bundled DXVK-on-Vulkan 1:1 Retail Pipeline.** Bundle DXVK (`d3d9` + `d3d11` -> Vulkan, `zlib/libpng`) across Windows and Linux as the primary 1:1 target-game renderer (`dxvk/` discovery + retail fastfile `TechniqueSet` DXBC + `GfxStateBits` + `GfxLightGrid` + `ReflectionProbe` + `.vision` execution), keeping native D3D and `wgpu` as fallbacks.
- [ ] **In-game verification gate.** Verify an Atlas-linked and edited CoDOL 3.19 zone boots and runs cleanly in `r1xo`.

## Phase 3 — Live link with r1xo & CoDOL Porting Workbench `[ ]`

### 3A — Live link with r1xo

Moved ahead of full Radiant geometry so Phase 2 edits (static models, entities, painter, physics drop) and Phase 3B ported assets get a live in-game verification loop early.

Atlas (x64) talks to the r1xo client component and r1xo-server over loopback. Everything is cheat-gated (`sv_cheats 1`, `devmap` sessions), off by default, and fails soft on a build mismatch.

- [ ] **Protocol first.** A small versioned message set (`hello` with build id, `camera`, `entity_edit`, `static_edit`, `reload`) with an Atlas-side client and a stub server, so the format is settled before any r1xo C code is written.
- [ ] **Milestone 1:** `livelink` client component skeleton, handshake, camera sync (game camera shown in the Atlas viewport).
- [ ] **Milestone 2:** entity edits via new server rcon commands (spawn, move, delete `script_model`s), modelled on the existing `codol_scriptmodels` command.
- [ ] **Milestone 3:** static-model live patching in client memory, verified against the offsets `mapwrite` already uses (QA and 3.19 handled separately).
- [ ] **Milestone 4:** One-click Build, stage, save and reload from an Atlas Project: Atlas links/writes the zone, stages it for `r1xo`, the server runs `map_restart`, and the client reloads.
- [ ] Out of scope: live lightmap or reflection re-baking; real-time BSP/collision rebuild (preview geometry only).

### 3B — CoDOL Porting Workbench (`Any Supported CoD -> CoDOL`)

Turns Atlas's multi-game readers (CoD4 through IW7 + BO2) into a repeatable, project-tracked porting pipeline targeting CoDOL first.

- [ ] **Transitive dependency resolver.** Select any weapon, xmodel, FX or map from a configured source game install; compute the full asset closure (`xmodel -> material -> techset/shader -> image`, `weapon -> xanim + sound + fx + localize + attachment`), deduplicate against stock CoDOL base zones, and flag missing or conflicting assets before build.
- [ ] **Declarative Material & Techset remapper.** Data-driven mapping tables from source-game techsets and texture channel layouts (PBR / spec-gloss / normal) to CoDOL techsets and IWI formats, with live 3D preview in Atlas's viewport.
- [ ] **GUI + headless CLI parity.** Every porting and linking workflow runs identically from the Porting Workbench UI and from scripted CLI commands (`atlas --project ...`) for automated regression testing.

## Phase 4 — Radiant-style geometry authoring & compilation `[ ]`

NetRadiant- and TrenchBroom-inspired, working on the Phase 2 `MapDocument` IR for CoD Online first, then IW3, IW4, and IW5.

### 4A — Geometry authoring & `.map` export

- [ ] 2D orthographic views (XY/XZ/YZ), grid and snapping, linked camera.
- [ ] Brush creation, resize, clipper, vertex/edge/face drag, CSG (hollow, merge, subtract).
- [ ] Bezier patches (terrain and curves), patch inspector.
- [ ] Surface Inspector and UV projection; texture browser.
- [ ] Visibility filters (structural, detail, caulk, clip, triggers, entities, lights); layers and groups.
- [ ] Entity and prefab library; keyvalue editor with per-game entity definitions.

### 4B — Direct zone compilation & hybrid BSP path

- [ ] **Native ClipMap / collision rebuild:** brush-to-convex-hull and collision-tree rebuild (studying `x64-zt`'s `clip_collision` and `clipmap` builders), lifting `mapwrite`'s current restriction against adding/deleting world brushes and new brush entities.
- [ ] **Hybrid BSP / `GfxWorld` path:** export `.map` and import compiled `.d3dbsp` geometry/lightmaps/PVS into CoDOL `GfxWorld` first so custom maps ship early, with a native Rust BSP/lightmap baker as a follow-up.
- [ ] `AddonMapEnts` support and hub-and-spoke export to CoD Online, IW3, IW4 and IW5; extend direct zone editing to IW3/IW4/IW5 layouts where the writers allow it.

## Phase 5 — Multi-game SDK expansion & polish `[ ]`

- [ ] **Multi-game `TargetBackend` ports:** implement zone writers, techset tables, entity schemas and Phase 3 live-link adapters for IW4 (IW4x), IW3 (iw3xo), IW5 and T6 using the proven CoDOL SDK contract.
- [ ] Deeper decoding for newer and container-only titles (IW6, S1, H1, H2, S2, IW7, HQ) informed by `x64-zt` and its `re_reference/` struct layouts as demand dictates.
- [ ] Release packaging, documentation site and a gated end-to-end test matrix for each supported title.

## Principles

- Atlas never modifies or ships game files; everything is read from an owned installation.
- Claims are labelled *verified* (checked against real files or a running game) or *assumed*; the README and tool output keep that distinction.
- A phase ships only when its exit criteria hold and the README, `--help` and docs match the app.
