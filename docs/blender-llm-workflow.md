# Blender & LLM-Assisted Modding Workflow (CoDOL v461 Default)

Atlas is designed to run identically from its GUI and headless CLI on any OS supporting `egui` + `wgpu` + Vulkan (Windows, Linux/Wayland/X11, macOS/MoltenVK) with read-only access to owned game asset directories.

## 1. Default Target

- **CoDOL 3.19 (v461)** is the default target across zone conversion (`--convertzone --to codol`), project creation (`--project init`), weapon attribute decoding (`weapon_fields.tsv`, 4,124-byte layout), and validation.
- QA 3.3.3.3 (v423) remains an explicit opt-in (`--to codol-qa` / `--target codol-qa`).

## 2. Scriptable CLI & JSON Contracts

| Command | Purpose |
|---|---|
| `atlas --project init DIR --target codol-3.19 --base-game PATH` | Create a Git-friendly `atlas-project.ini` workspace (`maps/`, `zone_source/`, `raw/`, `ported/`, `build/`) |
| `atlas --project info DIR` / `check` / `build` / `lint-gsc` | Inspect, validate, build/stage, and statically lint GSC scripts |
| `atlas --weaponinfo GAME_OR_ZONE WEAPON [--json]` | Inspect typed v461 weapon attributes (timing, RPM, reloads, ADS FOV, gun/view kick, headshake, dependencies) with `VERIFIED`/`PARTIAL`/`UNMAPPED` confidence tags |
| `atlas --renderweapon GAME_OR_ZONE WEAPON OUT.png [--hands MODEL] [--bg range|studio|dark] [--ads 0..1] [--size WxH]` | Headless Vulkan render of weapon viewmodel + optional viewhands on a procedural 3D backdrop |
| `atlas --exportweapon GAME_OR_ZONE WEAPON OUT_DIR [--preset cast|bo3|oat|all] [--with-hands MODEL] [--gdt]` | Export complete weapon bundle for Blender/CoD modding |
| `atlas --exportmodel GAME_FOLDER NAME OUT_DIR --format cast,glb` | Export xmodel + skeleton + skin weights + textures |
| `atlas --rendermap GAME_FOLDER ZONE.ff OUT.png [--world] [--shading ...] [--yaw D] [--pitch D] [--wire]` | Headless Vulkan render of map geometry and editor layers |
| `atlas --zone2map` / `atlas --map2zone` | Round-trip CoDOL map collision brushes, static models, and entities through Radiant `.map` |
| `atlas --convertzone SRC.ff --to codol OUT.ff` | Convert IW3/IW4/IW5 zone to CoDOL v461 (default) |

## 3. Weapon Rig Profile Round-Trip (`atlas-weapon-profile-v1`)

In the **Weapons** tab (`Port & Export -> Save profile…` / `Load profile…`), Atlas saves non-destructive JSON overrides under `ported/weapons/<name>.weapon-profile.json`:

```json
{
  "schema": "atlas-weapon-profile-v1",
  "weapon": "ak47_mp",
  "viewhands_override": "viewhands_opfor",
  "anim_overrides": {
    "WEAP_ANIM_RELOAD": "viewmodel_m4_reload"
  },
  "hidden_tags": ["tag_red_dot"],
  "viewmodel_offset": [0.0, 0.0, 0.0],
  "hip_fov": 65.0
}
```

Use this JSON as the handoff contract between the GUI Viewmodel Simulator, Blender scripts, and LLM-assisted porting automation.

## 4. Blender Round-Trip

1. Export a weapon bundle (`--preset cast` or **Weapons → Port & Export → Export weapon bundle…**) or model (`--exportmodel --format cast,glb`).
2. Import `.cast` (or `.glb`) into Blender with matching bone hierarchy and textures.
3. Re-export modified meshes/animations and track raw overrides inside the project's `raw/` and `ported/` folders (never modifying the read-only retail game directory).
4. Validate with `atlas --project check` and `atlas --project lint-gsc`, then render verification frames with `--renderweapon` / `--rendermap`.

## 5. Strict Safety & OS-Agnostic Guarantees

- All paths in manifests, virtual asset keys, and JSON profiles use normalized forward slashes (`/`).
- Platform-specific integrations (`reveal_path`, `IFS2.dll` helper, `oo2core` DLL loading, Windows resource embedding) are isolated cleanly behind `src/platform.rs`, `src/ifs.rs`, `src/oodle.rs`, and `[target.'cfg(windows)'.build-dependencies]`.
- `Cargo.toml` + `clippy.toml` enforce strict anti-panic and exhaustive-match rules (`unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `wildcard_enum_match_arm`, `undocumented_unsafe_blocks = "deny"`).
