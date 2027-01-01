<div align="center">

<img src="assets/logo/atlas.png" alt="atlas" width="180">

# atlas

Open Call of Duty fastfiles, export models and maps to [Cast](https://github.com/dtzxporter/cast) for Blender, and edit zones.

![Atlas v0.7.0 5-Workspace SDK showcase: Welcome, Library, 3D World Viewer, Weapons & Camo Studio, FX & Audio, and Build & Zone Compiler](docs/images/showcase.gif)

**Models, animations and maps export to [Cast](https://github.com/dtzxporter/cast) and import into Blender. Standalone CoDOL 3.19 (`v461`) `mod.ff` and custom usermap triplet compilation is built in.**

[What it does](#what-it-does) · [Gallery](#gallery) · [Tested games](#tested-games) · [Build](#build) · [Usage](#usage) · [Wiki](docs/wiki/Home.md) · [User Manual](docs/USER_MANUAL.md) · [Licence](#licence)

</div>

## What it does

- Browse images (IWI, IPAK, and DXGI BC1–BC7 inline + `.pak`-streamed textures), materials, sounds, models, animations, weapons, effects and maps.
- View 3D maps, models, weapons, animations and effects through a selectable hardware renderer (**Direct3D 9**, **Direct3D 11**, or **wgpu** — translating D3D9/D3D11 to Vulkan via runtime-loaded `dxvk-native` on Linux) with game-client shaders, baked lightmaps, multi-layer terrain blending, dynamic omni/spot/hero lights, animated water, placed static models and live in-map FX.
- Export images as PNG, TGA, TIFF or DDS, with normal maps repaired for OpenGL or DirectX.
- Browse and play effects across CoD4, WaW, MW2, BO1, MW3, BO2, CoD Online, Ghosts and Infinite Warfare (including IW7 `ParticleSystemDef` VFX).
- Play and export loaded and streamed sounds across CoD4, WaW, MW2, BO1, MW3, CoD Online, NX1, Ghosts (`soundfile*.pak` FLAC), Infinite Warfare (`.sabl`/`.sabs` FLAC), and BO2/BO3 `.sabs`/`.sabl` sound banks (`--sabinfo`).
- Export models, weapons and animations to Cast for Blender, or to glTF, OBJ, SEModel, SEAnim, XMODEL_EXPORT and XANIM_EXPORT, in the unit you pick, with animations baked to a key per frame if you want.
- Dump string tables, localize strings, weapon tables and raw files to CSV and JSON across every supported offline title.
- Unpack a zone to files, edit them, build it again (Call of Duty Online, Black Ops II).
- Compile standalone Call of Duty Online 3.19 (`v461`) `mod.ff` zones (Tier-1 `RawFile`, `LocalizeEntry`, `StringTable`, `GfxImage`, `Material`, `AddonMapEnts`, `NetConstStrings` + Tier-2 `XModel`/`XModelSurfs`, `XAnimParts`, `WeaponDef`, `WeaponAttachment`, `FxEffectDef`, `SoundAliasList`/`LoadedSound`) with transitive dependency closure, and compile hybrid `.d3dbsp` / Radiant `.map` custom usermap triplets (`mp_<map>.ff`, `mp_<map>_load.ff`, `mp_<map>_const.ff`) for `r1xo` via `Build & Zone` or `atlas --project build|check-closure`. *(Verified on unit & `Replay` round-trip suites with 0 dangling references; live `r1xo` client boot remains assumed until tested in-game.)*
- Convert zones between Call of Duty 4, Modern Warfare 2, Modern Warfare 3 and Call of Duty Online (`--convertzone SRC.ff --to GAME`).
- Check whether a zone reads cleanly (`--zonewalk iw3|t4|iw4|t5|iw5|t6|nx1|iw6|iw7`).
- Pack IWDs, convert DDS to IWI.
- Resolve hashed names via `hash_pkg/*.cdb` (`--hashpkg`) and detect modern packages (BO7, MW 2019+, Vanguard, WZM: detection and name lookup, `--newinfo`).

> [!NOTE]
> Standalone CoDOL 3.19 `mod.ff` and custom usermap triplet outputs are **verified** through `Zone::from_image`, `Replay` (0 dangling references), and `CodolBackend::validate_zone`; live in-game boot in `r1xo` remains **assumed** until tested in a running client. Black Ops II zones written by Atlas are unsigned and the retail game may refuse them.

## Gallery

| 3D World Viewer (`Direct3D 11` / `Vulkan` / `D3D9`) | Weapons Viewmodel Simulator & Camo Studio |
| :---: | :---: |
| ![Atlas World workspace rendering mp_rust in Direct3D 11](docs/images/workspace-world-3d.png) | ![Atlas Weapons workspace showing AK-47 ADS viewmodel and Camo Studio](docs/images/workspace-weapons-camo.png) |

| Build & Zone SDK (`mod.ff` & Usermap Compiler) | FX & Audio Explorer (Waveform / Spectrogram) |
| :---: | :---: |
| ![Atlas Build & Zone workspace with manifest editor, build targets, and Problems drawer](docs/images/workspace-build-zone.png) | ![Atlas FX & Audio workspace showing loaded sound waveform and metadata](docs/images/workspace-fx-audio.png) |

| Library Browser (Images & Materials) | Light Theme Support |
| :---: | :---: |
| ![Atlas Library workspace browsing game textures](docs/images/workspace-library-images.png) | ![Atlas Light theme across the 4-zone SDK shell](docs/images/theme-light.png) |

Full guides, step-by-step workflows, and FAQs live in the **[Atlas Wiki](docs/wiki/Home.md)** and [docs/USER_MANUAL.md](docs/USER_MANUAL.md). For LLMs and coding agents, see **[llms.txt](llms.txt)** and **[docs/LLMS.md](docs/LLMS.md)**.

## Tested games

- Call of Duty 4 (`iw3`)
- World at War (`t4`)
- Modern Warfare 2 (`iw4`)
- Black Ops (`t5`)
- Modern Warfare 3 (`iw5`, 32-bit and 64-bit)
- Black Ops II (`t6`)
- Call of Duty Online (all builds)
- Future Warfare, Xbox 360 development build (`nx1`)
- Call of Duty: Ghosts (`iw6`, all 812 zones verified, `imagefile*.pak` / `soundfile*.pak`, models, anims, weapons, FX, maps)
- Call of Duty: Infinite Warfare (`iw7`, all 682 zones verified, `imagefile*.pak` / `assetfile*.pak`, `.sabl`/`.sabs` FLAC audio, models, anims, weapons, VFX, maps)
- Advanced Warfare / Modern Warfare Remastered (`S1ff0100` / `S1ffu100` containers) and WWII (`s2`) container readers
- Call of Duty HQ (`cod26`), containers only, no decoding
- Modern titles (Black Ops 7, Modern Warfare 2019+, Vanguard, WZM): package detection and hash name lookup only, no asset decoding

## Build

Windows: download the zip from [Releases](https://github.com/kypwny/atlas/releases) and run `atlas.exe`. To build it yourself:

Prerequisites: Rust 1.95 or newer, from [rustup.rs](https://rustup.rs). On Windows pick the MSVC toolchain, which needs the Visual Studio Build Tools (the C++ workload).

```bash
cargo build --release
```

Run `atlas` and drop a game folder on the window, or `atlas GAME_FOLDER`. A zone folder like `zone/all` works too.

Call of Duty Online 3.19 `.ifs` archives also need the helper next to the program:

```bash
rustup target add i686-pc-windows-msvc
cd tools/ifs_helper && cargo build --release --target i686-pc-windows-msvc
```

On a retail Call of Duty Online installation the zones, models, images and sounds live inside `IIPS/IIPSDownload/ff_*.ifs`.
Atlas indexes the archives without upfront extraction, reads loose `.iwi` textures on demand in archive order, and materialises individual `.ff` zones into its user cache folder (`<cache>/atlas/codol-zones/`, overridable with `ATLAS_CACHE`) on first open; later runs reuse the cached files without reopening unchanged archives. The maps tab, the command line and the map editor all take those cached files by zone name.

On Linux, install `libdxvk_d3d9.so` / `libdxvk_d3d11.so` (`dxvk-native`) for Vulkan-translated Direct3D 9 / 11 rendering (falls back automatically to `wgpu` when absent).

Environment variables:

- `ATLAS_CACHE` — overrides the user cache folder (used for `.ifs` scan and `codol-zones/` caches).
- `CODOL_IFS_HELPER` — path to `ifs_helper.exe` when it is not next to `atlas.exe`.
- `CODOL_TEST_GAME` — a QA 3.3.3.3 install for the gated zone tests.
- `CODOL_TEST_319` — a 3.19 install for the gated zone, effect, `.ifs` and map-editing tests.
- `CODOL_TEST_QA` / `CODOL_TEST_MW2` / `CODOL_TEST_MWR` / `CODOL_TEST_IW7` / `CODOL_TEST_HQ` — optional game installs for gated integration tests.

> [!WARNING]
> Call of Duty HQ needs `oo2core_8_win64.dll` from the game's own folder. atlas doesn't ship it.

## Usage

### Export to Cast and import into Blender

1. In Blender 3.6 or newer, install the Cast add-on from [dtzxporter/cast](https://github.com/dtzxporter/cast/releases): Edit > Preferences > Add-ons > Install from Disk, then enable **Cast Support**.
2. In atlas: open the game folder, Models tab, select the model, tick **Cast**. For animations, type their names (or `prefix*`) into **animations**. Export.
3. In Blender: File > Import > Cast (.cast) and pick `xmodel/<name>.cast`. You get the armature, meshes, materials and the animations as actions. Textures are PNGs in `images/`.

Command line:

```text
atlas --buildindex GAME_FOLDER index.tsv
atlas --exportmodel GAME_FOLDER viewmodel_ak47 OUT_DIR --index index.tsv --format cast --anim "viewmodel_ak47_*"
```

`--unit inches|cm|m` and `--scale S` pick the unit of the positions, `--bake` keys every frame. In the Models tab the same are next to the formats.

Black Ops II writes each animation as its own `xanim/<name>.cast`. Import the model first, then the animations with the armature selected:

```text
atlas --t6export ZONE.ff OUT_DIR --format cast --anims "pb_stand_*" --images --ipak IPAK_DIR
```

### Export a weapon bundle

```text
atlas --exportweapon GAME_OR_ZONE WEAPON|PATTERN OUT_DIR [--preset cast|bo3|oat|all] [--with-hands MODEL] [--gdt]
atlas --exportweapon GAME_OR_ZONE --list
```

Exports a weapon's viewmodels, worldmodels, animations (with notetracks), textures, sound aliases and audio, `weapon.json`, and an optional `.gdt`.

### Effects

Effects tab, pick a zone (CoD4, WaW, MW2, BO1, MW3, BO2, CoD Online, Ghosts or Infinite Warfare), click an effect to play it. `common_mp` / `common` is read with it, for the materials and the effects it starts. R restarts; Repeat plays it again a second after it ends. Ground gives a floor that debris and sparks bounce on and that starts impact effects. Forward picks where the effect points: up (how map and impact effects play) or +X (how `playfx` without a direction plays it, used by most destructible props).

```text
atlas --fxdump GAME_FOLDER ZONE.ff [NAME_PART]
atlas --fxrender GAME_FOLDER ZONE.ff EFFECT OUT.png --at 100,500,1500
```

Not drawn like the game: no lighting or distance fades, the game's own random numbers, and collision only with the floor. Physics debris is a simple bouncing body, not PhysX.

### Sounds

Sounds tab, pick a zone or sound bank, click a sound to play it. Space plays or stops, Up and Down audition, E exports, Ctrl+C copies the name. Search takes `length:>2`, `rate:44100`, `channels:2`, `!word`.

```text
atlas --exportsound GAME_FOLDER|ZONE.ff OUT_DIR [--filter "length:>1 !amb"] [--format wav|flac|ogg]
atlas --sabinfo GAME_FOLDER|FILE.sabs
```

Reads loaded zone sounds, streamed `.iwd`/`.pk3` audio, `.sabs`/`.sabl` sound banks, and CoD Online `.ifs` audio without a running game. PCM, Microsoft/IMA ADPCM, FLAC, Ogg Vorbis and Opus decode for playback and export as WAV, FLAC or OGG; other codecs export as the bare data.

### Look at and edit a map

Maps tab, pick a zone, View map (or double-click a map row). Drag rotates, right-drag pans, wheel zooms, Shift for fine. Pick **Direct3D 9 (Game)**, **Direct3D 11 (BO2+)**, or **wgpu (Preview)** in the viewport toolbar (or Settings), switch **Vision** presets (`.vision` filmic color grading, Thermal, Night Vision), switch **Camera** between Orbit, Fly, and 1:1 CoD **Walk** (`PM_Move`), filter **Spawns** and **Clip** overlays, and toggle **FX** for live in-map `createfx` / `MapEnts` particle playback. The Lights box shows the sun and the omni, spot and hero lights. Map viewing supports Call of Duty 4, World at War, Modern Warfare 2 (PC), Black Ops, Modern Warfare 3, Call of Duty Online (all builds), Black Ops II, Future Warfare (NX1), Ghosts (IW6) and Infinite Warfare (IW7).

For Call of Duty Online maps, the map view also supports a synchronized **2D View** (`XY`/`XZ`/`YZ` with drag-to-draw brushes), selecting static models, entities and brushes, Move/Rotate/Scale world-axis gizmo edits with grid snapping, CSG Hollow/Clip/Subtract and brush surface/contents editing, preset entity placement, Rapier-backed model scatter painting, undo/redo, **Live Link** (`r1xo` loopback camera/vision/reload sync), and saving changes back to a `.ff` zone. The same round-trip is available from the command line via Radiant `.map` files:

```text
atlas --renderworld GAME_FOLDER ZONE.ff OUT.png [--renderer d3d9|d3d11|wgpu] [--size WxH] [--no-fx]
atlas --zone2map GAME_FOLDER ZONE.ff OUT.map
atlas --map2zone GAME_FOLDER ZONE.ff EDITED.map OUT.ff [--rebuild-bsp] [--render-new-brushes]
```

### Edit a raw file or string table

```text
atlas --unzone GAME_FOLDER ZONE.ff OUT_DIR
# edit the files in OUT_DIR; delete the ones you want removed
atlas --buildzone GAME_FOLDER OUT_DIR NEW.ff
```

Black Ops II: `--t6unzone ZONE.ff OUT_DIR` and `--t6buildzone OUT_DIR NEW.ff`. If another asset points into one you changed, it names both and stops.

### Dump the tables

```text
atlas --exportdata GAME_FOLDER OUT_DIR
```

### MW2 map to Call of Duty Online

```text
atlas --convertzone MW2.ff GAME_FOLDER OUT.ff
```

`--convertzone check MW2.ff` converts and runs the reader over the result.

### Export a map

```text
atlas --exportmap SRC.ff --to iw3|iw4|iw5|codol OUT_DIR [--dry-run]
```

Converts the zone and writes a folder to copy into the game: `usermaps/MAP` for Call of Duty 4, IW4x and Modern Warfare 3, `client_shipRetail/chinese` for Call of Duty Online QA (zone, `_load` and a generated `_const` zone with the marker file only, no netcode baselines; `--no-const` skips it). It prints which layout rules are verified and which assumed. Nothing is written into a game folder or tried in a game.

### Check a zone

```text
atlas --zonewalk iw3|t4|iw4|t5|iw5|t6|nx1|iw6|iw7 FILE_OR_FOLDER
```

Prints `exact`, or the asset, offset and reason where it stopped.

`atlas --help` lists every command.

## Roadmap

See [ROADMAP.md](ROADMAP.md): UI/UX consolidation, then the map editor, Radiant-style authoring and a live link with r1xo.

## Licence

GPL-3.0, see [LICENSE](LICENSE). Credits in [ATTRIBUTION.md](ATTRIBUTION.md). No game assets included. Not affiliated with Tencent, Activision or Treyarch.
