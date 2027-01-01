# Frequently Asked Questions (FAQ)

## General & Read-Only Safety
- **Does Atlas ever modify retail game files?**
  Never. All retail game folders (`base_game` and `sources`) are opened read-only. All compiled fastfiles, `.iwd` archives, and staging outputs go to `<project>/build/` and optional `stage_dir` (staging into `base_game` is refused).
- **How do I manage multiple CoD installs at once?**
  Click **Games** in the bottom-right footer (or `View → Games`) to register multiple read-only installs and switch between them instantly.

![Atlas Games Manager dialog](https://raw.githubusercontent.com/kypwny/atlas/main/docs/images/ui-games.png)

- **How do I customize themes, UI scale, and editor marker colors?**
  Press `Ctrl+,` (`Edit → Settings…`) to choose Dark/Light/Slate/Midnight/High Contrast themes, accent colors, UI scale, panel positions, and 3D map-editor marker colors.

![Atlas Settings dialog](https://raw.githubusercontent.com/kypwny/atlas/main/docs/images/ui-settings.png)

## Mapping & Map Modding
- **How do I compile a custom `r1xo` usermap?**
  1. Create a `codol-3.19` project in **Build & Zone** (`Ctrl+5`).
  2. Put your `.d3dbsp` (IBSP v22/v41) or Radiant `.map` in `<project>/maps/mp_<name>.d3dbsp` (or `.map`).
  3. Add a `map` target (`atlas --project add-target . mp_<name> --kind map --map maps/mp_<name>.map`).
  4. Click **Build Usermap** (or `atlas --project build . mp_<name> --stage`) to generate `mp_<name>.ff`, `mp_<name>_load.ff`, and `mp_<name>_const.ff`.
- **How do I edit a stock CoDOL map without recompiling BSP?**
  Open the map in **World** (`Ctrl+2`), use the Move/Rotate/Scale gizmo or Outliner, run **Check**, and click **Save zone…** (or `--zone2map` / `--map2zone` for Radiant round-trip).

## Weapon Modding & Camo Studio
- **Can I test a custom camo without compiling a `.ff`?**
  Yes. Open **Weapons** (`Ctrl+3`) → **Camo Studio**, click **Load Camo Texture…** (`.png`/`.dds`/`.iwi`), tune UV scale/tint/animation, and pick **Target Surfaces** live in 3D.
- **How do I inspect weapon bone tags and `HideTags`?**
  Open **Weapons** (`Ctrl+3`) → **Parts & Bones** to inspect `viewmodel`, `worldmodel`, `HideTags`, and clickable skeleton tags (`j_gun`, `j_bolt`, `tag_brass`, `tag_clip`, `tag_flash`).

## Data Mining & Asset Export
- **How do I dump all CSV tables, localized strings, and GSC scripts?**
  Open **Library → Scripts & Tables** (`Ctrl+1`) and click **Export all…**, or run `atlas --exportdata GAME_FOLDER OUT_DIR`.
- **How do I export models & animations into Blender?**
  Install the Cast add-on in Blender 3.6+, select **Cast (`.cast`)** in **Library → Models** or **Library → Animations**, and click **Export** (or use `atlas --exportmodel` / `atlas --exportweapon`).

## Verified vs Assumed
- **Verified:** All 373 unit & round-trip tests pass; compiled standalone `mod.ff` and usermap triplets open cleanly in `Zone::from_image`, replay 100% through `Replay` with `0` dangling references, and pass `CodolBackend::validate_zone`.
- **Assumed:** Live in-game boot of compiled standalone `mod.ff` and custom usermap triplets inside a running `r1xo` client has not yet been executed and remains gated on an in-game test session.
