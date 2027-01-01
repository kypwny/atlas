# Workspace 2: World & Map Editor (`Ctrl+2`)

The **World** workspace renders full retail and custom Call of Duty maps with selectable hardware backends (**Direct3D 11**, **Direct3D 9**, and **wgpu**, with `dxvk-native` Vulkan translation on Linux).

![Atlas World Workspace rendering mp_rust in Direct3D 11](https://raw.githubusercontent.com/kypwny/atlas/main/docs/images/workspace-world-3d.png)

![Headless Direct3D 11 world render of Black Ops II mp_raid](https://raw.githubusercontent.com/kypwny/atlas/main/docs/images/world-bo2-raid-d3d11.png)

## Key Features

- **3D Map Rendering:** Precompiled SM3.0/SM4.0 game-client shaders with baked lightmaps, multi-layer terrain blending, dynamic omni/spot/hero lights, animated water, placed static models, `.vision` grading, and live in-map `createfx` / `MapEnts` FX playback.
- **Interactive CoDOL Map Editor:** CPU raycast picking, world-axis Move/Rotate/Scale gizmo with grid/angle snapping (`Shift` bypass), static model & entity add/delete, deterministic Rapier-raycast scatter painter, Rapier3D physics drop-to-ground, and multi-step Undo/Redo (`Ctrl+Z` / `Ctrl+Y`).
- **Spatial & Gameplay Validation:** Live 3D overlays for collision wireframes, `target`↔`targetname` wiring & dangling-link checks, AI `NavGraph` islands & A* path testing, spawn clearance, and kinematic `TriggerPreview`.
- **Radiant `.map` Round-Trip:** Export any CoDOL map to Radiant `.map` (`--zone2map`), edit in Radiant or Atlas, and write back via `--map2zone` or compile a standalone usermap triplet in [Build & Zone](Build-and-Zone-Compiler.md).
