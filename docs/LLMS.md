# Atlas (`v0.7.0`) — Complete LLM & Agent Reference Index

> **Purpose:** Single-file reference map so any LLM or coding agent can locate every documentation section, UI workspace, screenshot, CLI command, binary zone serializer, and guardrail in `d:\atlas` without performing a full-repository discovery scan.

---

## 1. Documentation & Wiki Map

| Document | Role | Key Sections / Topics |
| :--- | :--- | :--- |
| [llms.txt](../llms.txt) | Root LLM index | Quick links to all docs, wiki pages, and specs |
| [AGENTS.md](../AGENTS.md) | Agent & contributor rules | Build/verify commands, GPL-3.0-only compliance, no retail data, evidence discipline |
| [README.md](../README.md) | Project overview | Feature list, workspace gallery, tested games, build steps, quick usage |
| [ROADMAP.md](../ROADMAP.md) | Single roadmap | Shipped vs in-progress vs planned phases (1A–5) |
| [docs/USER_MANUAL.md](USER_MANUAL.md) | Full illustrated manual | 12 chapters: Shell, 5 Workspaces, Bottom Drawer, CLI, Shortcuts, Caches, FAQ |
| [docs/wiki/Home.md](wiki/Home.md) | Wiki landing | 4-zone SDK shell, themes, navigation to all 8 topic pages |
| [docs/wiki/Library-Workspace.md](wiki/Library-Workspace.md) | Workspace 1 (`Ctrl+1`) | Images, Materials + Porting, Models, Animations, Scripts & Tables (data mining) |
| [docs/wiki/World-and-Map-Editor.md](wiki/World-and-Map-Editor.md) | Workspace 2 (`Ctrl+2`) | D3D11/D3D9/wgpu 3D maps, gizmos, Rapier physics, spatial checks, `.map` round-trip |
| [docs/wiki/Weapons-and-Camo-Studio.md](wiki/Weapons-and-Camo-Studio.md) | Workspace 3 (`Ctrl+3`) | FP viewmodel sim, ADS, CoDOL v461 modular assembly, Custom Camo Studio, HideTags |
| [docs/wiki/FX-and-Audio.md](wiki/FX-and-Audio.md) | Workspace 4 (`Ctrl+4`) | 3D FX player, Sound Explorer (waveform/spectrogram), WAV/FLAC/OGG export |
| [docs/wiki/Build-and-Zone-Compiler.md](wiki/Build-and-Zone-Compiler.md) | Workspace 5 (`Ctrl+5`) | Standalone `mod.ff` compiler, transitive closure, `.d3dbsp`/`.map` usermap triplets |
| [docs/wiki/CLI-Reference.md](wiki/CLI-Reference.md) | CLI handbook | `--project`, `--renderworld`, `--exportmodel`, `--exportweapon`, `--convertzone`, etc. |
| [docs/wiki/Shortcuts-and-Troubleshooting.md](wiki/Shortcuts-and-Troubleshooting.md) | Keymap & ops | Shortcuts table, `ATLAS_CACHE`, `ifs_helper`, Linux DXVK, Windows process cleanup |
| [docs/wiki/FAQ.md](wiki/FAQ.md) | FAQ | Read-only safety, mapping, weapon modding, data mining, verified-vs-assumed |
| [docs/ui-guidelines.md](ui-guidelines.md) | UI merge gate | 4-zone shell, 4px grid, theme colors, `fixed_panel_ui`, zero UI-thread blocking I/O |
| [docs/preview-guidelines.md](preview-guidelines.md) | Screenshot/GIF gate | `ATLAS_SHOT` / `ffmpeg` budgets (`showcase.gif` ≤ 2.5 MB, PNGs ≤ 1.0 MB @ 1280px) |
| [docs/codol-asset-parity.md](codol-asset-parity.md) | CoDOL schema matrix | 46-type walker & conversion parity |
| [docs/map-editing-v0.6.md](map-editing-v0.6.md) | Map editing record | Picking, gizmos, `mapwrite`, `clipwrite`, `worldwrite` |

---

## 2. Screenshot Inventory (`docs/images/`)

| File | Feature Shown | Referenced In |
| :--- | :--- | :--- |
| `showcase.gif` | 6-slide 5-Workspace SDK showcase (`960×594`, 864 KB) | `README.md`, `wiki/Home.md`, Release Notes |
| `workspace-welcome.png` | Blank Welcome/Start screen (`v0.7.0`) | `USER_MANUAL.md` §2, `wiki/Home.md` |
| `ui-settings.png` | Settings dialog (Themes, Accents, Scale, Layout, Markers) | `USER_MANUAL.md` §2, `wiki/FAQ.md` |
| `ui-games.png` | Multi-install Games Manager dialog | `USER_MANUAL.md` §2, `wiki/FAQ.md` |
| `ui-help-shortcuts.png` | Keyboard Shortcuts overlay (`F1`) | `USER_MANUAL.md` §10, `wiki/Shortcuts-and-Troubleshooting.md` |
| `theme-light.png` | Light theme across the 4-zone shell | `README.md`, `USER_MANUAL.md` §2, `wiki/Home.md` |
| `workspace-library-images.png` | Library → Images grid, filters, search, IWD staging | `README.md`, `USER_MANUAL.md` §3.1, `wiki/Library-Workspace.md` |
| `workspace-library-materials.png` | Library → Materials inspector & Port to Project | `USER_MANUAL.md` §3.2, `wiki/Library-Workspace.md` |
| `workspace-library-animations.png` | Library → Animations browser & Cast/SEAnim export | `USER_MANUAL.md` §3.4, `wiki/Library-Workspace.md` |
| `workspace-library-data.png` | Library → Scripts & Tables (CSV/Weapons/Localize/Raw) | `USER_MANUAL.md` §3.5, `wiki/Library-Workspace.md` |
| `workspace-world-3d.png` | World → `mp_rust.ff` live D3D11 3D viewport | `README.md`, `USER_MANUAL.md` §4.1, `wiki/World-and-Map-Editor.md` |
| `world-bo2-raid-d3d11.png` | Headless `--renderworld` Black Ops II `mp_raid` D3D11 | `USER_MANUAL.md` §4.1, `wiki/World-and-Map-Editor.md` |
| `workspace-weapons-hip-rig.png` | Weapons → AK-47 FP hipfire sim + Rig & Anims (23 slots) | `USER_MANUAL.md` §5.1, `wiki/Weapons-and-Camo-Studio.md` |
| `workspace-weapons-camo.png` | Weapons → AK-47 ADS sight alignment + Camo Studio | `README.md`, `USER_MANUAL.md` §5.2, `wiki/Weapons-and-Camo-Studio.md` |
| `workspace-weapons-parts.png` | Weapons → Desert Eagle Parts & Bones + HideTags | `USER_MANUAL.md` §5.3, `wiki/Weapons-and-Camo-Studio.md` |
| `workspace-fx-player.png` | FX & Audio → 3D Effects Player stage | `USER_MANUAL.md` §6.1, `wiki/FX-and-Audio.md` |
| `workspace-fx-audio.png` | FX & Audio → Sound Explorer + live Waveform | `README.md`, `USER_MANUAL.md` §6.2, `wiki/FX-and-Audio.md` |
| `workspace-build-zone.png` | Build & Zone → Manifest Editor, Build Targets, Problems Drawer | `README.md`, `USER_MANUAL.md` §7.2, `wiki/Build-and-Zone-Compiler.md` |
| `workspace-build-zone-diff.png` | Build & Zone → Collapsible Zone Diff Bottom Drawer | `USER_MANUAL.md` §8, `wiki/Build-and-Zone-Compiler.md` |

---

## 3. Codebase Architecture Map (`src/`)

### GUI Shell & 5 Workspaces (`src/app/`)
- `src/app.rs`: Top-level 4-zone shell, `SdkWorkspace` switching (`Ctrl+1..5`), footer status bar, `ATLAS_SHOT` / `ATLAS_UI` hooks.
- `src/app/menubar.rs` / `welcome.rs` / `palette.rs` / `jobs.rs`: Menu bar, Welcome screen, Command Palette (`Ctrl+K`), background `JobBoard`.
- `src/app/drawer.rs`: Collapsible Bottom Drawer (``Ctrl+` ``) — `Problems`, `Port Queue`, `Zone Diff`, `Output Log`, `Live Link`.
- `src/app/assetlist.rs` / `materialtab.rs` / `animtab.rs` / `datatab.rs` / `src/modeltab.rs`: **Workspace 1: Library**.
- `src/app/mapview.rs` / `mapeditor.rs`: **Workspace 2: World & Map Editor** (`D3D11`, `D3D9`, `wgpu`, picking, gizmos, overlays).
- `src/app/weapontab.rs` / `weapon_inspector.rs` / `src/weapon_camo.rs` / `src/weapon_def.rs` / `src/fpv_sim.rs`: **Workspace 3: Weapons & Camo Studio**.
- `src/app/effecttab.rs` / `soundtab.rs`: **Workspace 4: FX & Audio**.
- `src/app/buildtab.rs` / `projectui.rs`: **Workspace 5: Build & Zone** (background-threaded `Build mod.ff`, `Build Usermap`, `Dry-Run`, `Check Closure`, `Stage for r1xo`, Techset Remapper, Unlinker & Zone Diff).

### CoDOL 3.19 (`v461`) Standalone Compiler & Zone Engine (`src/zone/`)
- `src/zone/writer.rs`: `ZoneBuilder::new_empty(version)`, `intern_string`, `push_linked`, `build_standalone()` (two-pass `Replay` relocation & exact block sizing).
- `src/zone/fastfile.rs`: `open`, `seal`, `container_from_header` (reads `0x115`-byte header to obtain an unsigned `IWffu100` `Container` without inflating a stock zone).
- `src/zone/compile.rs`: Tier-1 v461 serializers (`RawFile` 36, `LocalizeEntry` 27, `StringTable` 37, `GfxImage` 10 from `.iwi`/`.dds`/`.png`, `MaterialTechniqueSet` 9, `Material` 5, `AddonMapEnts` 42, `NetConstStrings` 44).
- `src/zone/compile_tier2.rs`: Tier-2 v461 serializers (`XModelSurfs` 3, `XModel` 4 from `.glb`/`.xmodel_export`/IR, `XAnimParts` 2 from `.xanim_export`/IR, `WeaponDef` 28 v461 4,124 B, `WeaponAttachment` 43, `mp/coweapmodels/*` & `mp/coweapitems/*`, `FxEffectDef` 30, `LoadedSound` 13 `.wav`, `SoundAliasList` 11).
- `src/zone/linker.rs`: `ZoneManifest` (with recursive `>include`), `check_closure` transitive dependency resolver, standalone `mod.ff` build loop, `.iwd` packer, safe staging.
- `src/zone/usermap.rs`: `D3dBsp::parse` (IBSP v22/v41) & `D3dBsp::from_map_source`, CoDOL v461 `GfxWorld`/`ClipMap`/`ComWorld`/`GameWorldMp`/`FxWorld` emitters, and `build_usermap_triplet` (`mp_<map>.ff`, `_load.ff`, `_const.ff`).
- `src/zone/backend.rs`: `TargetBackend` trait, `CodolBackend`, `PreSaveReport`, `ZoneDiff`, `validate_map_source`.
- `src/zone/replay.rs` / `replay_more.rs` / `replay_world.rs`: Exact block-allocation walker used to verify every built zone (`0` dangling references).
- `src/project.rs`: `atlas-project.ini` `Workspace`, `.atlasproj` export/import, and `--project` CLI dispatcher.
- `src/porting.rs`: Transitive material/model closure, PBR-to-CoD texture packing, CoDOL 3.19 techset remapper.

---

## 4. Quick Build, Test & Verification Commands

```bash
cargo check --tests         # Must pass with 0 warnings
cargo test --lib            # 373 unit & round-trip tests (no retail install needed)
cargo build --release       # Release binary
```

### Headless CLI Entrypoints (`src/main.rs`)
- Project & Compiler: `atlas --project init|info|check|check-closure|lint-gsc|add-source|add-target|build|export|import ...`
- Rendering: `--renderworld`, `--rendermap`, `--rendermodel`, `--renderweapon`, `--fxrender`
- Export & Data Mining: `--exportmodel`, `--exportweapon`, `--exportsound`, `--exportdata`, `--dds2iwi`, `--iwi2dds`, `--packiwd`
- Zone & Map Editing: `--zone2map`, `--map2zone`, `--unzone`, `--buildzone`, `--convertzone`, `--exportmap`, `--zoneaudit`, `--zonewalk`, `--weaponinfo`, `--cache`

---

## 5. Non-Negotiable Guardrails & Evidence Status

- **License:** `GPL-3.0-only`. Never copy code from unlicensed repos (`iw3xo-radiant`, `sh1xo-radiant`, `harmony`).
- **Read-Only Installs:** Never write into retail game folders; keep local captures and scratch files inside `.local/` (gitignored).
- **UI Gate:** Zero blocking I/O on the UI thread, zero hardcoded RGB/hex colors, zero panics/unwraps in production code.
- **Verified vs Assumed:**
  - *Verified:* All 373 library tests, `Zone::from_image`, `Replay` (`0` dangling references), `CodolBackend::validate_zone`, CLI `--project` end-to-end builds, and `ATLAS_SHOT` UI captures.
  - *Assumed:* Live in-game boot of compiled standalone `mod.ff` and custom usermap triplets inside a running `r1xo` client (pending live client test).
