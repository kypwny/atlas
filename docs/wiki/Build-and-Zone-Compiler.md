# Workspace 5: Build & Zone Compiler (`Ctrl+5`)

The **Build & Zone** workspace turns Atlas into a complete standalone `mod.ff` and custom usermap compiler for `r1xo` (Call of Duty Online 3.19, fastfile `v461`).

![Atlas Build & Zone Workspace with Manifest Editor, Build Targets, and Problems Drawer](https://raw.githubusercontent.com/kypwny/atlas/main/docs/images/workspace-build-zone.png)

![Atlas Build & Zone Workspace with Zone Diff Drawer](https://raw.githubusercontent.com/kypwny/atlas/main/docs/images/workspace-build-zone-diff.png)

## Standalone `mod.ff` Compiler (No `base_zone` Required)

Atlas synthesizes CoDOL 3.19 (`v461`) zones from scratch via `ZoneBuilder::new_empty(VERSION_319)` with deduplicated script-string interning, exact block-3 pointer relocation, and full `Replay` + `CodolBackend::validate_zone` readback verification (`0` dangling references):

- **Tier-1 Assets:** `RawFile` (`.gsc`, `.csc`, `.vision`, `.cfg`, `.menu`), `LocalizeEntry` (`.str` or inline `key=value`), `StringTable` (`.csv`), `GfxImage` (from `.iwi`/`.dds`/`.png`, inline or streamed IWI v9), `MaterialTechniqueSet` (v461 212-byte named stock ref), `Material` (v461 104-byte header, `GfxStateBits`, shader constants, texture slots), `AddonMapEnts` (type 42), and `NetConstStrings` (type 44).
- **Tier-2 Assets:** `XModel` + `XModelSurfs` (from `.glb`, `.xmodel_export`, or IR), `XAnimParts` (from `.xanim_export` or IR, with delta tracks & interned notetracks), `WeaponDef` (v461 4,124 B) + `WeaponAttachment` (type 43) + modular `mp/coweapmodels/*` & `mp/coweapitems/*` recipe tables, `FxEffectDef`, and `LoadedSound` (`.wav`) / `SoundAliasList`.
- **Transitive Dependency Closure:** Automatically resolves `weapon -> xmodel + xanim + fx + sound + localize + attachment`, `xmodel -> material -> image + techset`, deduplicates against `ignore` rules, and flags missing assets in the **Problems** drawer before emitting.

## Custom Usermap Compiler for `r1xo`

- Reads compiled `.d3dbsp` (IBSP v22 / v41) geometry, lightmaps, planes, brushes, and entities — or synthesizes directly from Radiant `.map` files — and emits a complete CoDOL 3.19 `v461` map zone (`GfxWorld`, `ClipMap` with `colltree::Tree`, `ComWorld`, `GameWorldMp`, `FxWorld`, `AddonMapEnts`, `NetConstStrings`).
- Packages the full `r1xo` usermap triplet ready for `devmap mp_<map>`:
  - `build/mp_<map>.ff`
  - `build/mp_<map>_load.ff` (loadscreen `GfxImage` + `2d` `Material`)
  - `build/mp_<map>_const.ff` (via `const_zone::marker_only`)

## One-Click Background Actions (Zero UI-Thread Blocking)

All right-dock build buttons run on background worker threads with live JobBoard progress and push diagnostics directly to the **Problems** and **Zone Diff** bottom-drawer tabs:
- **Build `mod.ff`** — compile standalone mod target
- **Build Usermap** — compile `mp_<map>` triplet
- **Dry-Run** — validate & compile without writing files
- **Check Closure** — audit transitive dependencies & missing assets
- **Stage for `r1xo`** — build and safely copy outputs to `stage_dir` (refuses to write into read-only `base_game`)

> **Verification Status:** *Verified* through automated unit tests, `Zone::from_image`, `Replay` (`0` dangling references), and `CodolBackend::validate_zone`. Live boot in a running `r1xo` client remains *assumed* until tested in-game.
