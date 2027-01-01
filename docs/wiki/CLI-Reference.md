# Command-Line Interface (CLI) Reference

Run `atlas --help` for the complete up-to-date flag list.

## Project, Closure & Standalone Zone Compiler (`--project`)

```bash
# Initialize a new CoDOL 3.19 SDK project workspace
atlas --project init my_mod --name my_mod --target codol-3.19 --base-game "D:\Games\codol" --stage-dir "D:\r1xo\mods\my_mod"

# Add a custom usermap target
atlas --project add-target my_mod mp_custom --kind map --map maps/mp_custom.map

# Add a read-only porting source install
atlas --project add-source my_mod mw2 iw4 "D:\Games\mw2"

# Validate workspace, lint GSC scripts, and audit transitive asset closure
atlas --project check my_mod
atlas --project check-closure my_mod mod
atlas --project lint-gsc my_mod

# Dry-run, build standalone mod.ff / usermap triplets, and stage for r1xo
atlas --project build my_mod --all --dry-run
atlas --project build my_mod --all --stage

# Share portable unencrypted project archive (excludes build/ and retail binaries)
atlas --project export my_mod my_mod.atlasproj
atlas --project import my_mod.atlasproj restored_dir
```

## Headless 3D Rendering

```bash
atlas --renderworld  GAME_FOLDER ZONE.ff OUT.png --renderer d3d11 --size 1920x1080 --shading textured
atlas --rendermap    GAME_FOLDER ZONE.ff OUT.png --layers all --world --size 1920x1080
atlas --rendermodel  GAME_FOLDER MODEL   OUT.png --shading lit --yaw 35 --pitch 20
atlas --renderweapon GAME_OR_ZONE WEAPON OUT.png --bg range --ads 0.0 --size 1280x720
atlas --fxrender     GAME_FOLDER ZONE.ff EFFECT OUT.png --at 0,100,250,500
```

## Asset Export, Conversion & Zone Tools

```bash
atlas --exportmodel  GAME_FOLDER NAME OUT_DIR --format glb,cast --img-format png --normal opengl
atlas --exportweapon GAME_OR_ZONE WEAPON OUT_DIR --preset cast --gdt
atlas --exportsound  GAME_FOLDER OUT_DIR --format wav --filter "length:>1"
atlas --exportdata   GAME_FOLDER OUT_DIR
atlas --dds2iwi      IN.dds OUT.iwi --usage color --genmips
atlas --iwi2dds      IN.iwi OUT.dds
atlas --packiwd      OUT.iwd folder_or_files...
atlas --zone2map     GAME_FOLDER ZONE.ff OUT.map
atlas --map2zone     GAME_FOLDER ZONE.ff EDITED.map OUT.ff --rebuild-bsp --render-new-brushes
atlas --unzone       GAME_FOLDER ZONE.ff OUT_DIR
atlas --buildzone    GAME_FOLDER DIR OUT.ff [--signed]
atlas --convertzone  SRC.ff --to iw3|iw4|iw5|codol|codol-qa [GAME_FOLDER] OUT.ff
atlas --exportmap    SRC.ff --to iw3|iw4|iw5|codol OUT_DIR [--dry-run] [--force]
atlas --zoneaudit    GAME_FOLDER
atlas --weaponinfo   GAME_OR_ZONE WEAPON --json
atlas --cache        info|prune|clear [GAME_FOLDER] --json
```
