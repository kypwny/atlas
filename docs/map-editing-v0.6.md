# Map-view editing (shipped in v0.6.0)

Historical design record for the v0.6.0 CoDOL (QA 3.3.3.3 and 3.19) map-view editing milestone (formerly roadmap Step 3). For current sequencing, see [ROADMAP.md](../ROADMAP.md).

Goal: make the map view edit CoD Online map zones — click to select a static model, entity or brush; move/turn/scale with a gizmo; add and delete static models and entities; undo/redo; write the result back to a zone.

Design reference (no code or assets copied): `D:/IW4Studio_eval` (`jacob-schroeder/IW4Studio`, MIT — attributed in `ATTRIBUTION.md`).

## Phase 0 — Groundwork (done 2026-12-03)

- `src/zone/mapedit.rs`: `MapEdit` owns the opened zone, the source read from it, an undo `History<MapSource>` and the write-back (`plan`, `save`). One `checkpoint()` per gesture; `save` re-reads the baseline from the written zone.
- `mapwrite::build_image` is shared by `apply_with` (`--map2zone`) and `MapEdit::save`; `MapSource` is `Clone`.
- The map view keeps the document (`MapView::doc`) instead of discarding the source after building layers.
- A panicking map reader is contained (`catch_unwind`) and a disconnected channel is reported, so the view cannot stay "busy" forever.

## Phase 1 — Selection and picking (done 2026-12-03)

- `mapscene::Object` (`Static`, `Entity`, `Brush { model, brush }`) and `Part` (vertex/triangle ranges) tag every run of every editor layer; `Mesh` records the ranges as it draws.
- `MapView::pick` casts a CPU ray (`Camera::ray`, Möller–Trumbore) through the visible editor layers and returns the object under the pixel; `MapView::gizmo` projects the selection's origin and the three world axes.
- The right-hand inspector shows the selection (static name/origin/angles/scale; entity keys; brush sides/contents/materials), `Ctrl+Z`/`Ctrl+Y`, Save, snap, and the structure buttons. `Esc` or an empty click clears the selection.
- Unit tests verify that every layer triangle maps to a valid object (`mapscene`) and test ray hits and gizmo handle picking (`mapview`). `ATLAS_SELECTION=static:N|entity:N|brush:MODEL:INDEX` preselects for `SHOT` screenshots.

## Phase 2 — Transform gizmo and undo (done 2026-12-03)

- Three world-axis handles with Move / Rotate / Scale modes (rotate/scale for static models); one `checkpoint()` at drag start, then `MapEdit::source_mut()` is updated each frame.
- Drag is projected on the axis's screen direction and snapped (grid units, 15° or 5% steps); `Shift` frees snapping. Rotation turns the model's axis rows (angles derived) around the world axis.
- Live preview writes only the moved box/marker into its surface and calls `Viewer::update_surface`; the zone is not rebuilt until save. Undo/redo rebuilds the layers and re-uploads once.

## Phase 3 — Structure edits and saving (done 2026-12-03)

- Add (Duplicate) and Delete rebuild the world draw records, the instance bounds and the collision records from the working map; new models copy the record of a model of the same name. The 16-bit model lists of the culling nodes are repaired and their counts updated.
- `mapwrite::build` stages a structural change as its own revision when the same save also edits entities or brushes, so both land without corrupting offsets.
- Entities can be added, deleted and have keys edited from the inspector; adding/deleting world brushes and new brush entities remain out of scope here (tracked in `ROADMAP.md` Phase 4B).
- Save uses a file dialog and re-reads the written zone as the new baseline; `--map2zone` uses the same `build` path.

## Verification

- `cargo check --tests`
- `cargo test --lib`
- `cargo test --test mapwrite` with `CODOL_TEST_319` set (add/delete/combined/undo round-trip, `worldwrite::check` clean)
- `SHOT`/`ATLAS_MAP` GUI screenshots
