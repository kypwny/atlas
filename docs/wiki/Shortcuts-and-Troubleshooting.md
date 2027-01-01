# Shortcuts & Troubleshooting

## Keyboard Shortcuts

![Atlas Keyboard Shortcuts Overlay (F1)](https://raw.githubusercontent.com/kypwny/atlas/main/docs/images/ui-help-shortcuts.png)

| Shortcut | Scope | Action |
| :--- | :--- | :--- |
| `Ctrl+1` .. `Ctrl+5` | Global | Switch SDK Workspace (`Library`, `World`, `Weapons`, `FX & Audio`, `Build & Zone`) |
| `Ctrl+K` | Global | Toggle Command Palette |
| ``Ctrl+` `` | Global | Toggle Bottom Drawer (`Problems`, `Port Queue`, `Zone Diff`, `Output Log`, `Live Link`) |
| `Ctrl+F` | Global | Focus active search input |
| `Ctrl+,` | Global | Open Settings |
| `F1` | Global | Open Keyboard Shortcuts help |
| `Ctrl+Z` / `Ctrl+Y` | World Editor | Undo / Redo edit gesture |
| `F` | World Viewport | Toggle Orbit / Fly camera |
| `Shift` (hold) | World Editor | Bypass grid/angle snap during gizmo drag |
| `Esc` | World / Weapons | Clear selection, cancel drag, or unlock FP mouse cursor |
| `WASD` / `LMB` / `RMB` / `R` / `V` / `F` | Weapons (FP) | Move, fire, ADS, reload, melee, inspect |

## Caches & Environment Variables

- `ATLAS_CACHE` — overrides the cache directory (`codol-zones/`, metadata indexes). Manage via `Tools → Clear Scratch Cache` or `atlas --cache info|prune|clear`.
- `CODOL_IFS_HELPER` — path to `ifs-helper.exe` (32-bit `i686-pc-windows-msvc` helper required for CoDOL 3.19 `ff_*.ifs` archives).
- **Linux Renderer:** Install `libdxvk_d3d9.so` / `libdxvk_d3d11.so` (`dxvk-native`) for Vulkan-translated D3D9/D3D11 rendering; Atlas automatically falls back to `wgpu` when absent.
- **Orphaned Windows Processes:** If a crashed test run locks a cache file, stop lingering processes with `Get-Process atlas | Stop-Process -Force`.
