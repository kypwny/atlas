# Atlas Wiki (`v0.7.0`)

Welcome to the **Atlas** documentation wiki — the GPL-3.0-only native Rust desktop SDK (`egui`/`eframe` + Vulkan / Direct3D 11 / Direct3D 9) and CLI workbench for browsing, rendering, exporting, converting, editing, and compiling Call of Duty fastfiles and maps.

![Atlas v0.7.0 5-Workspace SDK Showcase](https://raw.githubusercontent.com/kypwny/atlas/main/docs/images/showcase.gif)

> **Read-Only Safety:** Atlas reads your legally owned local installations strictly read-only. All build outputs go into your project's `build/` folder and optional `stage_dir`.

## Quick Navigation

- **[Library Workspace (`Ctrl+1`)](Library-Workspace.md)** — Images, Materials, Models, Animations, and Scripts & Tables
- **[World & Map Editor (`Ctrl+2`)](World-and-Map-Editor.md)** — Multi-renderer 3D World Viewer, Map Editing, Gizmos, and Radiant `.map` Round-Trip
- **[Weapons & Camo Studio (`Ctrl+3`)](Weapons-and-Camo-Studio.md)** — First-person Viewmodel Simulator, Modular Assembly, and Custom Camo Studio
- **[FX & Audio (`Ctrl+4`)](FX-and-Audio.md)** — 3D Effects Player and Sound Explorer (Waveform / Spectrogram)
- **[Build & Zone Compiler (`Ctrl+5`)](Build-and-Zone-Compiler.md)** — Standalone CoDOL 3.19 (`v461`) `mod.ff` & Hybrid `.d3dbsp` Custom Usermap Triplet Compiler
- **[CLI Reference](CLI-Reference.md)** — Complete headless CLI command reference (`--project`, `--renderworld`, `--exportmodel`, `--convertzone`, etc.)
- **[Shortcuts & Troubleshooting](Shortcuts-and-Troubleshooting.md)** — Global keymap, caches, themes, and Windows/Linux setup
- **[FAQ](FAQ.md)** — Frequently asked questions for mapping, weapon modding, SDK management, and data mining
- **[LLM Reference Index](https://github.com/kypwny/atlas/blob/main/docs/LLMS.md)** (`llms.txt`) — Single-file documentation & architecture map for LLMs and coding agents

## Application Shell

![Atlas v0.7.0 Welcome Screen](https://raw.githubusercontent.com/kypwny/atlas/main/docs/images/workspace-welcome.png)

Atlas uses a unified **4-zone SDK shell**:
1. **Menu Bar** (`File · Edit · View · Project · Live Link · Tools · Help`)
2. **Workspace Bar** (`Ctrl+1..5`: `Library`, `World`, `Weapons`, `FX & Audio`, `Build & Zone`)
3. **Dockable Workbench + Bottom Drawer (`Ctrl+\``)** (`Problems`, `Port Queue`, `Zone Diff`, `Output Log`, `Live Link`)
4. **Footer Status Bar** (live background JobBoard progress, active engine badge, `Games`, and `Drawer` pills)

All four built-in themes (**Dark**, **Light**, **Slate**, **Midnight**) plus **High Contrast** are supported:

![Atlas Light Theme](https://raw.githubusercontent.com/kypwny/atlas/main/docs/images/theme-light.png)
