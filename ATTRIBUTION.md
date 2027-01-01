# Attribution

atlas is GPL-3.0-only (see LICENSE). The program contains no game assets, and the files it reads from your installation remain the
property of their owners. Not affiliated with Tencent, Activision or Treyarch.

## Code ported or adapted

- **OpenAssetTools** (Laupetin and contributors, GPL-3.0, https://github.com/Laupetin/OpenAssetTools)
  - `src/wavelet.rs` is a port of `IwiWaveletDecoder.cpp`; `src/wavelet_tables.rs` is generated from it (`scripts/gen_wavelet_tables.py`).
  - The Black Ops II fastfile container (`src/zone/t6*.rs`) follows its zone loading and writing code, and `SALSA20_KEY` is the constant it publishes. atlas does not make Treyarch's RSA signatures.
  - The zone walker (`src/zone/schema_walk.rs`, `src/zone/schema/*.json`) uses its structure definitions and loading rules, in compact generated form.
  - The model, animation and IWI layouts in `src/export/`, `src/anim.rs` and `src/iwi.rs` were checked against its code. The writers are our own.
- **The project owner's own server code** (codol-qa-server, r1xo-server): `src/zone/fastfile.rs`, `src/zone/replay*.rs` and `src/model.rs` are ports of it, licensed GPL-3.0 here. The 3.19 NetConstStrings category table and parser in `src/zone/ncs.rs` were measured against its `v461_ncs.c`, the type-42 addon map-entities record in `src/zone/addon.rs` against its `codol_map_entities.c` / `codol_assets.h`, and the type-45 MarketplaceData header size in `src/zone/replay_more.rs` against its `v461_attach.c`.

## Formats and layouts learned from other projects (no code copied)

- **ZoneTool** (GPL-3.0, https://github.com/ZoneTool/zonetool): IW4 structure definitions behind `src/zone/stock.rs` and the stock zone walkers.
- **IwIUniversalTool** by Rastishka225 (MIT, https://github.com/Rastishka225/IwIUniversalTool): the IPAK container layout (`src/ipak.rs`), re-checked against the installed files.
- **harmony** by g-rl (https://github.com/g-rl/harmony, no licence stated, so only its public design notes were read):
  the Call of Duty HQ container facts (`src/zone/hq.rs`, `src/kapi.rs`, `src/oodle.rs`) and the idea and scope of the Sounds tab.
- **HashIndex** by ate47 (MIT, https://github.com/ate47/HashIndex): the `.wni` format and name hash (`src/hashindex.rs`). No index data is bundled.
- **ifs-tool** by Maurice Heumann (MIT, https://github.com/momo5502/ifs-tool): how to call the game's own `IFS2.dll` (`tools/ifs_helper`). The DLL is not shipped.
- **Cast** by dtzxporter (MIT, https://github.com/dtzxporter/cast): the Cast format description behind `src/export/cast.rs`; `tools/blender_cast_check.py` runs it headless.
- **Hyde** by EthanC and **Jekyll** (MIT): what the data tables export (`src/data.rs`).
- **Greyhound** (Scobalula) and **WraithXArchon** (DTZxPorter), both GPL-3.0: the loaded sound record and the WAV, FLAC and ADPCM header values used by `src/sound.rs`.
- **Black Ops II Sound Studio** by master131 (MIT): the Black Ops II `.sabs`/`.sabl` sound bank layout (`src/sab.rs`).
- **Saluki** by echo000 and dest1yo (https://github.com/echo000/saluki-releases): the feature set that the search words, image export options, material export, model units and bake, export marks and camera controls follow. Its README and guide were read only.
- **IW4 Studio / IW4 Radiant** by Jacob Schroeder (MIT, https://github.com/jacob-schroeder/IW4Studio): the interaction design of the map editor — one undo step per gesture, screen-space picking of placed objects, translate handles, and the staged save. No code copied.
- **DXVK / `dxvk-native`** by Philip Rebohle, Joshua Ashton, and contributors (zlib/libpng license, compatible with GPL-3.0-only, https://github.com/doitsujin/dxvk): `src/d3d9.rs` and `src/d3d11.rs` discover and dynamically load a bundled `dxvk/` directory (`d3d9.dll`, `d3d11.dll`, `dxgi.dll` on Windows; `libdxvk_d3d9.so`, `libdxvk_d3d11.so` on Linux, staged via `scripts/fetch_dxvk.sh`) via `Direct3DCreate9Ex` / `D3D11CreateDevice` to execute Direct3D 9 and Direct3D 11 game-client rendering pipelines identically on Vulkan across platforms, falling back to system D3D or `wgpu` when absent. When DXVK binaries are bundled in `dist/`, DXVK's upstream `LICENSE` notice is included inside `dxvk/LICENSE`.
- **`iw4L`** (Apache-2.0, compatible with GPL-3.0-only): `src/sm3_wgsl/` is adapted from its `d3d9_sm3`, `d3d9_decl`, and `d3d9_state` crates (pure-Rust `#![forbid(unsafe_code)]` D3D9 SM1-SM3 bytecode decoder and deterministic WGSL lowering engine for native Vulkan/`wgpu`). `MaterialState` bit decoding (`srgb_write`, 4-level `polyoffset_level`, `SurfacePassKind` pass ordering) was cross-checked against its `render_material` and `asset_world` crates.
- **phil81334**'s WaW tool family (GPL-3.0): the idea and feature set of the image browser. No code copied.
- Tom_Bmx XmodelUtils (closed): its strings were read to cross-check the XMODEL_EXPORT layout. It was never run.

## Measured here

The Modern Warfare 3 corrections in `tools/gen_zone_schema.py` were read from the game's own loader functions by static analysis of the
installed executable (never run). Every CoDOL-side value in the zone converters was measured on real QA zones.

## Icon font

- **Tabler Icons** (https://github.com/tabler/tabler-icons, MIT): `assets/fonts/atlas-icons.ttf` is a subset of its webfont
  (only the glyphs the interface uses, remapped into the private-use area). The glyph map is in `src/theme.rs`.

## Built with

egui/eframe, wgpu, rodio, glam, rapier3d, bytemuck, pollster, rsa, aes, sha2, flate2, lz4_flex, encoding_rs, serde_json, `image`, `zip`, `rfd`, `dirs`, `anyhow`, `claxon`, `flacenc`, `lewton`, `ogg`, `rusty_vorbis`, `opus-pure`, `winresource` (MIT, Apache-2.0, or BSD-3-Clause).
