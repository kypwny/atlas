# Workspace 1: Library (`Ctrl+1`)

The **Library** workspace unifies all five read-only asset browsers across CoD4 (IW3), WaW (T4), MW2 (IW4), BO1 (T5), MW3 (IW5), BO2 (T6), CoD Online (1.1 / QA / 3.19 `.ifs`), NX1, Ghosts (IW6), and Infinite Warfare (IW7).

![Atlas Library Workspace — Images Browser](https://raw.githubusercontent.com/kypwny/atlas/main/docs/images/workspace-library-images.png)

## Sub-Modes

- **Images:** Browse IWI (v6/v8/v9/v27), IPAK, and DXGI BC1–BC7 `.pak` textures with format/type/alpha filters, mip & channel inspection, PNG/TGA/TIFF/DDS export (with OpenGL/DirectX normal repair), `DDS → IWI`, and `Pack IWD`.
- **Materials:** Inspect semantic texture bindings (`colorMap`, `normalMap`, `specularMap`), `GfxStateBits`, shader constants, and techsets; click **Port to Project** to stage materials + texture closures into `Build & Zone`.

![Atlas Library Workspace — Materials Inspector](https://raw.githubusercontent.com/kypwny/atlas/main/docs/images/workspace-library-materials.png)

- **Models:** Multi-renderer 3D viewer (`Direct3D 11`, `Direct3D 9`, `wgpu`) with skeleton/weights, per-surface visibility, and export to **Cast** (for Blender), **glTF (.glb)**, **OBJ+MTL**, **SEModel**, and **XMODEL_EXPORT**.
- **Animations:** Stream `XAnimParts` with bone-overlap model pairing, skeletal playback, notetracks, and export to **Cast**, **SEAnim**, and **XANIM_EXPORT**.

![Atlas Library — Animations Browser](https://raw.githubusercontent.com/kypwny/atlas/main/docs/images/workspace-library-animations.png)

- **Scripts & Tables (Data Mining):** Browse and bulk-export `RawFile` scripts/menus, `StringTable` CSVs, `LocalizeEntry` strings, `WeaponDef` tables, and `NetConstStrings`.

![Atlas Library — Scripts & Tables Data Mining](https://raw.githubusercontent.com/kypwny/atlas/main/docs/images/workspace-library-data.png)
