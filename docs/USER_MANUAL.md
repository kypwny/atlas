# Atlas — Official User Manual & Field Guide (v0.7.0)

> **Atlas** is a **GPL-3.0-only** native desktop SDK (`egui`/`eframe` + Vulkan / Direct3D 11 / Direct3D 9) and command-line workbench for browsing, rendering, exporting, converting, and editing Call of Duty fastfiles, maps, models, animations, weapons, effects, and audio.
>
> All game installations are accessed **strictly read-only** — Atlas never modifies or patches your retail game files.

---

## Table of Contents

1. [Overview & Supported Titles](#1-overview--supported-titles)
2. [Getting Started & Application Shell](#2-getting-started--application-shell)
3. [Workspace 1: Library (`Ctrl+1`)](#3-workspace-1-library-ctrl1)
   - [Images Browser & IWD Packing](#31-images-browser--iwd-packing)
   - [Materials Inspector & Porting](#32-materials-inspector--porting)
   - [Models Viewer & Indexing](#33-models-viewer--indexing)
   - [Animations Browser & Exporters](#34-animations-browser--exporters)
   - [Scripts & Tables (Data)](#35-scripts--tables-data)
4. [Workspace 2: World & Map Editor (`Ctrl+2`)](#4-workspace-2-world--map-editor-ctrl2)
   - [3D Map Rendering & Shaders](#41-3d-map-rendering--shaders)
   - [Map Editing, Gizmos & Validation](#42-map-editing-gizmos--validation)
   - [Radiant `.map` Round-Trip & Cross-Title Export](#43-radiant-map-round-trip--cross-title-export)
5. [Workspace 3: Weapons & Camo Studio (`Ctrl+3`)](#5-workspace-3-weapons--camo-studio-ctrl3)
   - [First-Person Viewmodel Simulator](#51-first-person-viewmodel-simulator)
   - [Custom Camo Studio](#52-custom-camo-studio)
   - [Weapon Inspector, XAnim Overrides & Export](#53-weapon-inspector-xanim-overrides--export)
6. [Workspace 4: FX & Audio (`Ctrl+4`)](#6-workspace-4-fx--audio-ctrl4)
   - [Effects Player & Inspector](#61-effects-player--inspector)
   - [Sound Explorer, Spectrum & Export](#62-sound-explorer-spectrum--export)
7. [Workspace 5: Build & Zone SDK (`Ctrl+5`)](#7-workspace-5-build--zone-sdk-ctrl5)
   - [Projects & `.atlasproj` Archives](#71-projects--atlasproj-archives)
   - [Manifest & Closure, Techset Remapper, Unlinker & Zone Diff](#72-manifest--closure-techset-remapper-unlinker--zone-diff)
8. [Bottom Drawer (`Ctrl+\``) & Live Link](#8-bottom-drawer-ctrl--live-link)
9. [Command-Line Interface (CLI) Reference](#9-command-line-interface-cli-reference)
10. [Keyboard Shortcuts & Controls](#10-keyboard-shortcuts--controls)
11. [Caches, Settings & Troubleshooting](#11-caches-settings--troubleshooting)

---

## 1. Overview & Supported Titles

Atlas reads your legally owned local installations read-only and supports multiple Call of Duty engine generations:

| Title / Engine | Containers & Formats | Capabilities |
| :--- | :--- | :--- |
| **Call of Duty Online (CoDOL 3.19 v461 & QA 3.3.3.3)** | `.ff`, encrypted `ff_*.ifs` (IIPS), `hires/`, IWI v9 | Full asset browsing, 3D world rendering, live map editing, `.map` round-trip, unzone/buildzone, weapon simulator, FX, audio, porting, Live Link |
| **CoD 4: Modern Warfare (IW3)** | `.ff`, `.iwd`, IWI v6 | Images, materials, models, anims, weapons, 3D maps, data, audio, zone conversion |
| **World at War (T4) / Black Ops I (T5)** | `.ff`, `.iwd`, IWI v6/v8 | Images, unsigned zone walking, data, models, anims, weapons |
| **Modern Warfare 2 (IW4)** | `.ff`, `.iwd`, IWI v8 | Full browsing, 3D world rendering (`mp_rust`, etc.), models, anims, weapons, FX, audio, cross-title map/zone export |
| **Modern Warfare 3 (IW5)** | `.ff`, `.iwd`, IWI v8 | Images, materials, models, anims, weapons, 3D maps, data, audio, zone conversion |
| **Black Ops II (T6)** | `.ff`, `.ipak`, `.sabs`/`.sabl` | Models, anims, weapons, IPAK textures, 3D world preview, T6 unzone/buildzone |
| **Future Warfare (NX1)** | Xbox 360 `.ff` | Asset walking, models, weapons, audio |
| **Ghosts (IW6) & Infinite Warfare (IW7)** | `.ff`, `.pak` | Asset walking, models, anims, materials, weapons, FX, 3D world loading |
| **AW (S1) / MWR (H1) / CoD HQ (cod26)** | `S1ff0100`/`.ff`, `.xpak`/`.xsub`, `.cdb`/`.wni` | Container inspection, decompression, hash lookup, offline asset probing |

> **GitHub Wiki Tip:** Each `##` chapter in this manual maps cleanly to an individual GitHub Wiki page. Copy sections into separate `.md` pages (`Home.md`, `Library-Workspace.md`, `World-and-Map-Editor.md`, etc.) and upload your own local screenshots into the wiki repo's `images/` folder.

---

## 2. Getting Started & Application Shell

### Launching Atlas
- **Blank Start Screen:** Double-click `atlas.exe` (or run `atlas` with no arguments) to open the Welcome screen.

![Atlas v0.7.0 Welcome screen](images/workspace-welcome.png)
- **Direct Folder Open:** Run `atlas "D:\path\to\game_folder"` or drag-and-drop a game folder, `.ff` fastfile, or `atlas-project.ini` directly onto the window.
- **Instant Fastfile Mode:** Use `File → Load Map…` (or click **Load Map…** on the Welcome screen) to open a single `.ff` map immediately without scanning the entire game install.

### The Four-Zone Shell
Every screen in Atlas follows the same non-blocking 4-zone layout:

```text
+------------------------------------------------------------------+
| 1. Menu Bar       File · Edit · View · Project · Live Link · ... |
+------------------------------------------------------------------+
| 2. Workspace Bar  Library · World · Weapons · FX & Audio · Build |
+-----------------+------------------------------+-----------------+
| 3. Left Panel   |      Central Viewport /      |  Right Panel    |
| (Outliner /     |       Content Canvas         |  (Inspector /   |
|  Asset List)    |                              |   Properties)   |
+-----------------+------------------------------+-----------------+
| 3b. Bottom Drawer (Ctrl+`)  Problems · Port Queue · Diff · Log   |
+------------------------------------------------------------------+
| 4. Footer Bar     Job Progress · Engine · Path · Games · Drawer  |
+------------------------------------------------------------------+
```

- **Themes & Scaling:** Switch between **Dark**, **Light**, **Slate**, **Midnight**, and **High Contrast** (or custom `.ini` themes) under `View → Theme` or `Edit → Settings…` (`Ctrl+,`).

![Atlas Settings dialog showing Theme, Accent colors, Interface scale, Workspace layout, and Map Editor Markers](images/ui-settings.png)

![Atlas Light theme across the 4-zone SDK shell](images/theme-light.png)

- **Multi-Install Games Manager:** Click **Games** in the bottom-right footer (or `View → Games`) to register multiple owned Call of Duty folders and switch installs instantly without re-scanning.

![Atlas Games Manager dialog for managing read-only game folders](images/ui-games.png)

- **Command Palette:** Press `Ctrl+K` at any time to jump to any workspace, action, or tool without touching the mouse.
- **Background Job Board:** All zone scans, `.ifs` extractions, model/anim indexing, and exports run on background worker threads with live progress in the bottom-left footer.

---

## 3. Workspace 1: Library (`Ctrl+1`)

![Atlas Library workspace browsing textures](images/workspace-library-images.png)

The **Library** workspace consolidates all five read-only asset browsers under one top-level workspace bar: **Images**, **Materials**, **Models**, **Animations**, and **Scripts & Tables**.

### 3.1 Images Browser & IWD Packing
- **Search & Filter:** Press `Ctrl+F` to focus search; filter by compression format (`DXT1`, `DXT3`, `DXT5`, `DXN`, `BGRA`, etc.), map type (`2D`, `Cube`), alpha presence, source archive, duplicates, or favourites.
- **Inspector (`Details`):** Inspect dimensions, mip chain, IWI version, format, and source path; preview individual mip levels and channels (`RGBA`, `RGB`, `R`, `G`, `B`, `A`); export single or batch images to `PNG`, `TGA`, `TIFF`, or `DDS`.
- **Utilities (`Tools` menu):**
  - **DDS to IWI…** converts `.dds` textures into retail `.iwi` with configurable usage (`color`, `normal`, `ui`, `clamp`, `raw`) and automatic mip generation.
  - **Pack IWD…** stages images (including **Add shown to IWD** from the current filter) and builds a verified `.iwd` archive.

### 3.2 Materials Inspector & Porting

![Atlas Library — Materials Inspector showing semantic textures, blend/cull state, and Port to Project](images/workspace-library-materials.png)

- Displays every zone material with its image count, blend mode (`opaque`, `alpha blend`, `additive`, `premultiplied`), and cull state (`two-sided`, `back`).
- **Step-by-step: Porting a Material into a CoDOL Project**
  1. Open your source game folder in **Library → Materials**.
  2. Filter by name (`Ctrl+F`), select the material, and inspect its `colorMap` / `normalMap` / `specularMap` slots on the right.
  3. Click **Port to Project** to write `<project>/ported/materials/<name>.json`, decode textures to `ported/images/*.png`, and append to `zone_source/ported.csv`.
  4. Switch to **Build & Zone → Techset Remapper** (`Ctrl+5`) and click **Auto-Remap All** to map the techset onto CoDOL 3.19 (`v461`).

### 3.3 Models Viewer & Indexing
- **Automatic Indexing:**
  - On **IW3 / T4 / IW4 / T5 / IW5 / T6 / NX1 / IW6 / IW7**, Atlas streams zone-embedded models in parallel using targeted `ModelsOnly` decoding and caches zero-model zones via `zone-presence-<hash>.bin`.
  - On **CoDOL**, Atlas builds a per-install binary model index (`model-index-<hash>.bin`) or loads an external `.tsv` index (`Load Index…` or `ATLAS_INDEX`).
- **3D Viewport:** Supports **Vulkan**, **Direct3D 11**, and **Direct3D 9** backends; switch shading (`Game Lit`, `Clay`, `Albedo`, `Normals`, `Specular`, `UV Grid`, `UV Map`, `Vertex Colors`, `Materials`), culling, wireframe, and per-surface visibility.
- **Export Formats:** `glTF (.glb)`, `Wavefront OBJ+MTL`, `XMODEL_EXPORT`, `SEModel`, and `Cast` (with full skeleton, skin weights, and textures).

### 3.4 Animations Browser & Exporters

![Atlas Library — Animations Browser showing loaded animations, Cast/XANIM_EXPORT/SEAnim toggles, and Preview pane](images/workspace-library-animations.png)

- Streams `XAnimParts` across all game zones with frame count, FPS, bone count, and loop status.
- **Step-by-step: Exporting Animations to Blender**
  1. Filter animations with `Ctrl+F` (multi-select with `Ctrl+Click` or `Shift+Click`).
  2. Tick **Cast (`.cast`)** (and optionally **Bake keys** and unit scale `inches` / `cm` / `m`).
  3. Click **Export selected…** (or **Export filtered…**) and import into Blender via `File → Import → Cast (.cast)` with the model armature selected.

### 3.5 Scripts & Tables (Data Mining)

![Atlas Library — Scripts & Tables showing String tables, Weapons, Localised text, Raw files, Export all, and live CSV grid](images/workspace-library-data.png)

- Unified data-mining viewer for four structured zone data categories:
  1. **String tables** (`.csv` spreadsheets with column headers and row counts)
  2. **Weapons** (decoded tabular weapon stats)
  3. **Localised text** (`KEY -> display string` localization entries)
  4. **Raw files** (GSC/CSC scripts, `.vision` files, menus, and configs)
- Export individual files or bulk-dump the entire game's data via **Export all…**.

---

## 4. Workspace 2: World & Map Editor (`Ctrl+2`)

### 4.1 3D Map Rendering & Shaders

![Atlas World workspace rendering mp_rust in Direct3D 11 with live shading, sky, and layer controls](images/workspace-world-3d.png)

![Headless Direct3D 11 world render of Black Ops II mp_raid via atlas --renderworld](images/world-bo2-raid-d3d11.png)

- **Map List (`Zones` sidebar):** Lists all zones in the install with size and detected engine; toggle **Maps only** to hide `common`/`localized` zones.
- **Hardware Renderers:** Switch live between **Direct3D 11** (full HLSL world/FX/sky shaders), **Vulkan (`wgpu`)**, and **Direct3D 9**.
- **Viewport Controls:**
  - Shading: `Game Lit`, `Clay`, `Lightmap`, `Albedo`, `Normals`, `Specular`, `Wireframe`.
  - Layers & Visuals: `Static models`, `Sun & Sky`, live `FX`, `Normal` / `Spec` maps, `Clip` collision overlays, `Vision` file overrides, `Lights` markers, and `Grid`.
  - Camera: `Orbit` (`drag` rotate, `right-drag` pan, `wheel` zoom) or `Fly` (`F` toggles fly mode; `WASD` + mouse look; adjust fly speed `u/s`), plus orthographic presets (`Persp`, `XY`, `XZ`, `YZ`, `Frame`).

### 4.2 Map Editing, Gizmos & Validation
- **Selection & Picking:** Click any static model, entity, or collision brush in the 3D viewport (or pick from the **Outliner** panel with category filters and search).
- **Transform Gizmo:** World-axis **Move**, **Rotate**, and **Scale** gizmos with configurable grid/angle snapping (`Shift` temporarily bypasses snapping).
- **Undo / Redo:** Full gesture-level checkpoint stack (`Ctrl+Z` / `Ctrl+Y`).
- **Validation & Save:** Click **Check** to run spatial/entity/brush validation (surfaced in both the inspector and the Bottom Drawer's `Problems` tab). **Save zone…** runs a pre-save validation gate before writing edits back to a CoDOL `.ff` fastfile.

### 4.3 Radiant `.map` Round-Trip & Cross-Title Export
- Export any CoDOL map's collision brushes, brush entities, static models, and entities to a Radiant `.map` (`--zone2map`), edit in Radiant/NetRadiant, and write changes back with `--map2zone` (supporting `--rebuild-bsp` and `--render-new-brushes`).
- Use `--exportmap` or `--convertzone` to convert maps between `iw3`, `iw4`, `iw5`, `codol`, and `codol-qa` with automatic `usermaps/` packaging.

---

## 5. Workspace 3: Weapons & Camo Studio (`Ctrl+3`)

### 5.1 First-Person Viewmodel Simulator

![Atlas Weapons workspace showing AK-47 hipfire viewmodel simulator and Rig & Anims inspector with 23 weapon slots](images/workspace-weapons-hip-rig.png)

- **Automatic Rig & Anim Loading:** Opening the Weapons tab automatically scans weapon bundles, rigs/models, and XAnims in the background.
- **Authentic CoD Viewmodel Kinematics:**
  - True CoD Hor+ FOV (`65°` default 4:3 horizontal mapped to vertical FOV).
  - Proper `DObj` attachment (`tag_view` eye alignment, `tag_weapon` / `j_gun` bone mounting, relative `j_gun` child-bone animation for slides/bolts/clips, and authentic 1-track `tag_ads` ADS sight alignment).
  - Interactive **Skybox Range**, **Studio Cyclorama**, **Range Grid Room**, and **Clear Dark** backdrops.
- **Live Playable Controls (Click viewport to lock mouse):**
  - `WASD` Move · `Shift+W` Sprint (`sprint_in` → `sprint_loop` → `sprint_out`) · `C` Cycle Stance (`Stand` / `Crouch` / `Prone`) · `Space` Jump & Landing Dip
  - `LMB` Fire (with RPM, recoil kick, muzzle flash, and `*_fire_ads` when aiming) · `RMB` Hold ADS (`tag_ads` alignment + FOV zoom)
  - `R` Reload (`reload` / `reload_empty`) · `V` Melee · `F` Inspect · `Esc` Unlock cursor

### 5.2 Custom Camo Studio

![Atlas Weapons workspace showing AK-47 ADS sight alignment and Camo Studio inspector with retail skins, custom texture loader, UV controls, and Target Surfaces](images/workspace-weapons-camo.png)

Preview custom weapon camos and animated shaders **instantly in 3D without compiling a fastfile or launching the game**:
1. Open the **Camo Studio** tab in the right Weapon Inspector.
2. Browse **Retail Skins & Camos** (`gunXModel` slots) or click **Load Camo Texture…** (`.png`, `.tga`, `.jpg`, `.bmp`, or `.iwi`).
3. Configure **UV Scale**, **UV Offset**, **Color Tint**, and live animation modes:
   - `Static`
   - `Scroll UV` (configurable U/V scroll speed)
   - `Hue Cycle` (prismatic animated tint)
   - `Pulse Glow` (configurable pulse speed & depth)
4. Use **Target Surfaces** checkboxes to apply the camo only to specific receiver/body surfaces while keeping optics, rails, or magazines untouched.

### 5.3 Weapon Inspector, XAnim Overrides & Export

![Atlas Weapons workspace showing Desert Eagle Parts & Bones inspector with HideTags and Skeleton & Moving Parts](images/workspace-weapons-parts.png)

- **Rig & Anims:** Switch `Weapon Model`, pick compatible player `Viewhands` (ranked by `tag_view`/`tag_weapon` bone support, defaulting to player viewhands), inspect `Weapon Slots`, or assign any loaded XAnim non-destructively via **XAnim Override**.
- **Attributes / Parts & Bones / Recoil & Sim:** Inspect decoded binary `WeaponDef` fields (with offset provenance `VERIFIED`/`PARTIAL`), toggle `HidePartBits` per bone tag, and tune live recoil/sway/FOV overrides.
- **Port & Export:** One-click export of a complete weapon bundle (models, animations + notetracks, textures, sound aliases & audio, `weapon.json`, optional `.gdt`) with presets (`cast`, `bo3`, `oat`, `all`).

---

## 6. Workspace 4: FX & Audio (`Ctrl+4`)

### 6.1 Effects Player & Inspector

![Atlas FX & Audio workspace showing Effects player with zone dropdown, speed/repeat/ground controls, and 3D stage](images/workspace-fx-player.png)

- Select any zone from the `Zone` dropdown to load its `FxEffectDef` library (with `common_mp` child-effect resolution).
- Real-time 3D particle/beam/trail/model playback with `Pause`, `Restart`, `Repeat`, playback `speed` slider, `Ground` grid, `Child effects` toggle, and forward-axis selector (`up` / `x`).
- Bottom **Elements** panel breaks down every `FxElemDef` (spawn timing, lifetime, velocity, visuals, materials, and child emitters).

### 6.2 Sound Explorer, Spectrum & Export

![Atlas FX & Audio workspace showing Sound Explorer with loaded WAV list, metadata inspector, and live Waveform player](images/workspace-fx-audio.png)

- Browse loaded zone sounds and streamed `.iwd` / `.pk3` / `.sabs` / `.ifs` audio sources.
- **Search Query Syntax:** Filter by name or structured predicates (`length:>2`, `rate:44100`, `!ambient`).
- **Studio Waveform & Spectrum Player:** Real-time audio playback (`Space` play/stop, `Up`/`Down` navigate, `E` export, `Ctrl+C` copy name) with oscilloscope/waveform, peak/RMS dB meters, and spectrogram modes.
- **Batch Export:** Export selected or filtered sounds to `WAV`, `FLAC`, or `OGG`.

---

## 7. Workspace 5: Build & Zone SDK (`Ctrl+5`)

### 7.1 Projects & `.atlasproj` Archives
- Create or open a structured mod workspace (`atlas-project.ini`) with target game selection (`CoDOL 3.19`, `IW4`, `IW3`, etc.), multiple **Build Targets**, and **Porting Source Installs**.
- Share workspaces cleanly via `File → Export Project Archive…` / `Import Project Archive…` (unencrypted Deflate `.atlasproj` excluding `build/` outputs and retail binaries).

### 7.2 Manifest & Closure, Techset Remapper, Unlinker & Zone Diff

![Atlas Build & Zone workspace with Problems drawer](images/workspace-build-zone.png)

- **Manifest & Closure:** Edit `.zone` manifests live with instant `ZoneManifest::parse` validation (including recursive `>include` expansion) and view staged entries in `zone_source/ported.csv`.
- **Techset Remapper:** Scan ported materials and remap cross-engine techsets declaratively for CoDOL 3.19 (`v461`) with one-click auto-remap.
- **Unlinker & Zone Diff:** Background-threaded `.ff` fastfile inspector, unlinker (`--unzone`), rebuilder (`--buildzone`), and stock-vs-built zone diffing.
- **Right Dock (Zero-Block Background Builds):** Project paths, staging folder, validation checklist, and one-click **Build `mod.ff`**, **Build Usermap** (`mp_<map>.ff` + `_load.ff` + `_const.ff` triplet), **Dry-Run**, **Check Closure** (pushes missing/warning diagnostics into the `Problems` drawer), and **Stage for `r1xo`** actions. *(Verified via `Replay` readback with 0 dangling references and `CodolBackend::validate_zone`; live `r1xo` client boot is assumed until verified in-game.)*

---

## 8. Bottom Drawer (`Ctrl+\``) & Live Link

![Atlas Build & Zone workspace with the collapsible Zone Diff bottom drawer open](images/workspace-build-zone-diff.png)

Press ``Ctrl+` `` (or click **Drawer** / **Problems (N)** in the footer) to dock the collapsible diagnostics console:
- **Problems:** Unified list of errors and warnings from the active project workspace and open map editor.
- **Port Queue:** Live view of `zone_source/ported.csv` with quick jump to `ported/` and `Techset Remapper`.
- **Zone Diff:** Output of the latest project/linker build, fastfile inspection, or map write plan.
- **Output Log:** Filterable, copyable timestamped runtime log.
- **Live Link:** Connect to a running `r1xo` / CoD game client (`127.0.0.1`), sync the 3D editor camera to the game, push active `.vision` edits live, and trigger `map_restart` reloads (also accessible from the `Live Link` menu).

---

## 9. Command-Line Interface (CLI) Reference

Run `atlas --help` for full usage. Key workflows:

```bash
# Open GUI directly on a game install
atlas "D:\path\to\game_folder"

# Project management, closure checks, standalone mod.ff / usermap builds & GSC linting
atlas --project init|info|check|check-closure|lint-gsc|add-source|add-target|build|export|import ...

# Headless 3D rendering (no window required)
atlas --renderworld GAME_FOLDER ZONE.ff OUT.png --renderer d3d11 --size 1920x1080 --shading textured
atlas --rendermap   GAME_FOLDER ZONE.ff OUT.png --layers all --world --size 1920x1080
atlas --rendermodel GAME_FOLDER MODEL   OUT.png --shading lit --yaw 35 --pitch 20
atlas --renderweapon GAME_OR_ZONE WEAPON OUT.png --bg range --ads 0.0 --size 1280x720
atlas --fxrender    GAME_FOLDER ZONE.ff EFFECT OUT.png --at 0,100,250,500

# Asset extraction & conversion
atlas --exportmodel  GAME_FOLDER NAME OUT_DIR --format glb,cast --img-format png --normal opengl
atlas --exportweapon GAME_OR_ZONE WEAPON OUT_DIR --preset cast --gdt
atlas --exportsound  GAME_FOLDER OUT_DIR --format wav --filter "length:>1"
atlas --exportdata   GAME_FOLDER OUT_DIR
atlas --dds2iwi      IN.dds OUT.iwi --usage color --genmips
atlas --iwi2dds      IN.iwi OUT.dds
atlas --packiwd      OUT.iwd folder_or_files...

# Map & fastfile workflows
atlas --zone2map     GAME_FOLDER ZONE.ff OUT.map
atlas --map2zone     GAME_FOLDER ZONE.ff EDITED.map OUT.ff --rebuild-bsp --render-new-brushes
atlas --unzone       GAME_FOLDER ZONE.ff OUT_DIR
atlas --buildzone    GAME_FOLDER DIR OUT.ff [--signed]
atlas --convertzone  SRC.ff --to iw3|iw4|iw5|codol|codol-qa [GAME_FOLDER] OUT.ff
atlas --exportmap    SRC.ff --to iw3|iw4|iw5|codol OUT_DIR [--dry-run] [--force]

# Diagnostics & cache management
atlas --zoneaudit    GAME_FOLDER
atlas --weaponinfo   GAME_OR_ZONE WEAPON --json
atlas --cache        info|prune|clear [GAME_FOLDER] --json
```

---

## 10. Keyboard Shortcuts & Controls

![Atlas Keyboard Shortcuts overlay (F1)](images/ui-help-shortcuts.png)

| Shortcut | Scope | Action |
| :--- | :--- | :--- |
| `Ctrl+1` .. `Ctrl+5` | Global | Switch SDK Workspace (`Library`, `World`, `Weapons`, `FX & Audio`, `Build & Zone`) |
| `Ctrl+K` | Global | Toggle Command Palette |
| ``Ctrl+` `` | Global | Toggle Bottom Drawer (`Problems` / `Port Queue` / `Zone Diff` / `Output Log` / `Live Link`) |
| `Ctrl+F` | Global | Focus active asset list search box |
| `Ctrl+,` | Global | Open Settings |
| `F1` | Global | Open Keyboard Shortcuts help |
| `Ctrl+Z` / `Ctrl+Y` | World Editor | Undo / Redo edit gesture |
| `F` | World Viewport | Toggle Orbit / Fly camera mode |
| `Shift` (hold) | World Editor | Bypass grid/angle snap during gizmo drag |
| `Esc` | World / Weapons | Clear selection, cancel active drag, or unlock FP mouse cursor |
| `WASD` / `Shift` / `C` / `Space` | Weapons (FP) | Move, sprint, cycle stance, jump |
| `LMB` / `RMB` / `R` / `V` / `F` | Weapons (FP) | Fire, hold ADS, reload, melee, inspect |
| `Up` / `Down` / `Space` / `E` | Sounds | Navigate list, play/stop audio, export selected sound |

---

## 11. Caches, Settings & Troubleshooting

- **On-Disk Metadata Caches:** Stored under your user cache directory (override with `ATLAS_CACHE`). Includes per-install `zone-*.bin`, `ifs-*.bin`, `model-index-*.bin`, and `zone-presence-*.bin` (default budget `64 MiB` metadata + `128 MiB` extracted `.ff` scratch). Manage via `Tools → Clear Scratch Cache` or `atlas --cache info|prune|clear`.
- **Settings File:** Persisted in `atlas.ini` (theme, layout widths, renderer backend, recent folders/projects, per-tab sort preferences).
- **CoDOL 3.19 `.ifs` Support:** Requires the 32-bit `ifs_helper` binary (`tools/ifs_helper`, built for `i686-pc-windows-msvc`) alongside Atlas when reading encrypted `ff_*.ifs` archives.
- **Renderer Fallback:** If Direct3D 11 fails to initialize on a given GPU/driver, switch to **Vulkan** or **Direct3D 9** from any 3D viewport's renderer dropdown or `Edit → Settings…`.
- **Orphaned Processes on Windows:** If a prior crashed session holds a lock on the cache or executable, close any lingering `atlas.exe` in Task Manager (or `Get-Process atlas | Stop-Process -Force`).

---

## 12. Frequently Asked Questions (FAQ)

### General & Safety
- **Does Atlas ever modify my retail game installation?**
  No. All game folders (`base_game` and `sources`) are opened strictly read-only. Build outputs always go into `<project>/build/` and optionally `<project>/stage_dir` (Atlas explicitly refuses to stage into `base_game`).
- **Why do I see `[WARN] base_game not set` in Build & Zone?**
  Without `base_game`, Atlas still compiles and validates standalone `mod.ff` and usermap triplets through `Replay` (`0` dangling references), writing unsealed zone images. Point `base_game` to your owned CoDOL 3.19 install so Atlas can read its archive key and seal unsigned `IWffu100` fastfiles for `r1xo`.
- **What is the difference between *verified* and *assumed* in Atlas docs?**
  *Verified* means tested against real files, `Zone::from_image`, `Replay` (`0` dangling references), and `CodolBackend::validate_zone`. *Assumed* means the binary format follows measured retail/server invariants but has not yet been booted inside a live `r1xo` client.

### Mapping & Custom Usermaps
- **How do I compile a custom `r1xo` usermap from scratch?**
  1. Create a project in **Build & Zone** (`target = codol-3.19`).
  2. Place your compiled `.d3dbsp` (or Radiant `.map`) in `<project>/maps/mp_<name>.d3dbsp` (or `.map`).
  3. Add a `map` target (`atlas --project add-target . mp_<name> --kind map --map maps/mp_<name>.map`).
  4. Click **Build Usermap** (or run `atlas --project build . mp_<name> --stage`). Atlas emits and verifies `mp_<name>.ff`, `mp_<name>_load.ff`, and `mp_<name>_const.ff`.
- **Can I edit a stock CoDOL map without recompiling BSP?**
  Yes. Open the map in **World** (`Ctrl+2`), move/add/delete static models or entities, run **Check**, and click **Save zone…** (or export to `.map` via `--zone2map`, edit in Radiant, and write back via `--map2zone`).

### Weapon Modding & Camo Studio
- **Do I need to compile a fastfile to test a custom camo?**
  No. Open **Weapons** (`Ctrl+3`) → **Camo Studio** → **Load Camo Texture…** (or drag-and-drop any `.png`/`.dds`/`.iwi`), adjust UV scale/tint/animation, and toggle **Target Surfaces** live in 3D.
- **How do I compile a custom weapon into `mod.ff`?**
  Place your `.glb` / `.xmodel_export` models in `raw/xmodel/`, `.xanim_export` anims in `raw/xanim/`, material JSONs in `ported/materials/`, textures in `ported/images/`, weapon JSON in `raw/weapons/mp/`, add `weapon,<name>` to `zone_source/mod.zone`, click **Check Closure**, then **Build `mod.ff`**.

### Data Mining & Asset Export
- **How do I export a weapon or character with animations to Blender?**
  Install the Cast add-on in Blender 3.6+, then in Atlas **Library → Models** (or **Weapons → Port & Export**) select **Cast (`.cast`)** and click **Export**, or run `atlas --exportweapon GAME WEAPON OUT_DIR --preset cast`.
- **How do I dump all CSV string tables, localized strings, and GSC scripts from a game?**
  Open **Library → Scripts & Tables** and click **Export all…**, or run `atlas --exportdata GAME_FOLDER OUT_DIR`.

### For LLMs & Coding Agents
- See **[llms.txt](../llms.txt)** (concise root index) and **[docs/LLMS.md](LLMS.md)** (complete structured reference map of every workspace, CLI command, binary serializer, and documentation anchor).
