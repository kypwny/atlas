# Workspace 3: Weapons & Camo Studio (`Ctrl+3`)

The **Weapons** workspace is a live 3D first-person viewmodel simulator, CoDOL 3.19 (`v461`) modular attachment workbench, and zero-compile Custom Camo Studio.

![Atlas Weapons Workspace showing AK-47 hipfire simulator and Rig & Anims inspector](https://raw.githubusercontent.com/kypwny/atlas/main/docs/images/workspace-weapons-hip-rig.png)

![Atlas Weapons Workspace showing AK-47 ADS viewmodel and Camo Studio](https://raw.githubusercontent.com/kypwny/atlas/main/docs/images/workspace-weapons-camo.png)

![Atlas Weapons Workspace showing Desert Eagle Parts & Bones and HideTags inspector](https://raw.githubusercontent.com/kypwny/atlas/main/docs/images/workspace-weapons-parts.png)

## Key Features

- **First-Person Viewmodel Simulator:** Interactive `FP` / `Orbit` camera with selectable viewhands, lockable hip/ADS FOV sliders, fire/burst/reload/ADS/recoil/headshake simulation, and procedural zero-asset backdrops (`Range`, `Studio`, `Dark`).
- **CoDOL 3.19 (`v461`) Modular Assembly:** Real 4,124-byte attribute decoding (`VERIFIED`/`PARTIAL`/`UNMAPPED` provenance) and modular attachment sub-model mounting onto weapon bone tags.
- **Custom Camo Studio:** Drag-and-drop any `.png`, `.tga`, `.jpg`, `.bmp`, or `.iwi` onto the live 3D viewmodel with UV scale/offset, color tint, animation modes, and per-surface target toggles — no game compile needed.
- **Weapon Bundle Export:** Export complete weapon bundles (viewmodels, worldmodels, animations + notetracks, textures, sounds, `weapon.json`, optional `.gdt`) via GUI or `atlas --exportweapon`.
