# Atlas UI & UX Design Guidelines

Strict, enforceable standards for every UI, tab, panel, viewport, and workspace change in Atlas. Goal: Atlas must look, behave, and respond like a **native professional 3D SDK** (Blender / TrenchBroom / Unreal / VS Code discipline), never like a patchwork open-source utility.

Every rule below is a **merge gate**. If a change violates a rule, fix the UI before shipping.

---

## 1. Design References (Adopted Decisions)

Patterns only — no third-party assets or screenshots are committed or shipped (see `.agents/rules/editor-references.md`).

- **Blender:** Non-blocking, mode-aware workspace headers; translucent floating viewport chrome; proportional panels that never cover the active 3D canvas; consistent right-hand inspector (`N`-panel).
- **TrenchBroom:** Ultra-concise toolbars, numeric snap/grid controls inline with units, minimal prose, direct manipulation with crisp visual feedback.
- **Unreal Engine:** Project-first blank start screen, unified asset outliner/details split, dockable bottom Output/Log/Problems drawer, clear read-only vs editable indicators.
- **VS Code:** Slim top menu bar (`File · Edit · View · Project · Tools · Help`), single-row status bar as the sole home for workspace/diagnostics pills, command palette (`Ctrl+K`) ergonomics, keyboard-first navigation.
- **NetRadiant:** Predictable orthographic/perspective viewport discipline and per-game entity/layer filtering.

---

## 2. Application Shell Anatomy

Every screen lives inside the exact same **four-zone shell**:

```text
┌────────────────────────────────────────────────────────────────┐
│ 1. Menu Bar      File · Edit · View · Project · Tools · Help   │  slim, 1 row, never wraps
├────────────────────────────────────────────────────────────────┤
│ 2. Workspace Bar Library · World · Weapons · FX & Audio · Build│  5 SDK workspaces + mode pills
├───────────────┬───────────────────────────────┬────────────────┤
│ 3. Left Panel │     Central Canvas / Grid     │  Right Panel   │  resizable, fixed outer rect
│   (Outliner/  │    (3D Viewport or Content)   │  (Inspector /  │  (never shrinks on empty/busy)
│    Browser)   │                               │   Properties)  │
├───────────────┴───────────────────────────────┴────────────────┤
│ 3b. Bottom Drawer (Ctrl+`, optional)  Problems · Port · Diff   │  collapsible diagnostics dock
├────────────────────────────────────────────────────────────────┤
│ 4. Footer Bar    Status / Progress   ·  Engine · Path · Pills  │  1 row, truncated, never wraps
└────────────────────────────────────────────────────────────────┘
```

1. **Menu Bar (`src/app/menubar.rs`):** Global commands only (`File`, `Edit`, `View`, `Project`, `Tools`, `Help`). Never duplicate status badges here. Never wrap onto two lines.
2. **Workspace Bar (`src/app.rs`):** Top-level navigation across the **5 SDK Workspaces** (`Ctrl+1..5`: **`Library`**, **`World`**, **`Weapons`**, **`FX & Audio`**, **`Build & Zone`**) plus the active workspace's sub-mode pills and panel-visibility toggles (`Details`, `Zones`, `Drawer`). Global actions (`Open`, `Rescan`, `Settings`, `Pack IWD`, `Help`) are **forbidden** in the workspace bar.
3. **Central Workbench & Collapsible Bottom Drawer (`Ctrl+\``):** When no game folder or project is open, render the **Welcome / Start screen** (`src/app/welcome.rs`). Never drop users into an empty broken grid or a blank `"Open a folder first."` label. An optional collapsible Bottom Drawer (`Problems`, `Port Queue`, `Zone Diff`, `Log`) docks cleanly above the footer without displacing the outer shell.
4. **Footer Status Bar (`src/app.rs`):** Single-row, fixed height (`ui.spacing().interact_size.y`), text truncated cleanly. Left side: active tab status + background progress bar/spinner. Right side: active engine/version badge, active folder path, and status/drawer pills (`Build & Zone`, `Games`, `Drawer` / `Log`, `Live Link`).

**Single-source-of-truth rule:** Any action or badge may live in **one** primary chrome location. Do not show the same button/pill simultaneously in the menu bar, tab strip, and footer.

---

## 3. Spacing, Sizing & Layout Rules

- **Base grid:** Use multiples of `4 px` (`4`, `8`, `12`, `16`, `24`). Avoid arbitrary floats (`7.0`, `11.0`, `13.0`).
- **Fixed panel geometry:** Every resizable `egui::Panel` body MUST run inside `crate::app::fixed_panel_ui` so loading, empty, or error states never cause panel jitter or collapse.
- **Standard panel widths:**
  - Outliner / Browser (left): default `280–380 px` (persisted in `atlas.ini`).
  - Inspector / Details (right): default `320–460 px` (persisted in `atlas.ini`).
  - Modal / floater windows: `default_width` `380–620 px`, centered via `extras::floater`.
- **Two-column property grids:** Use `egui::Grid` with right-aligned or uniform-width muted labels in column 0 and interactive controls (`DragValue`, `ComboBox`, `TextEdit`) in column 1. Spacing: `[8.0, 4.0]`.
- **Scroll discipline:** Toolbars, headers, and action rows stay pinned; only lists, grids, logs, and property bodies scroll. Always set `auto_shrink([false, false])` on primary `ScrollArea`s.
- **Corner radius:** `4 px` for buttons/inputs/pills, `6 px` for toasts/inline cards, `8 px` for major surfaces (Welcome card).
- **Hairline dividers:** Prefer `ui.separator()` or subtle 1px theme-tinted strokes (`alpha ≈ 32–60`) over heavy nested boxes.

---

## 4. Typography & Copy Discipline

- **Proportional font** for all labels, headings, buttons, tabs, tooltips, and section titles.
- **Monospace font** strictly for:
  - file paths & asset keys,
  - numbers/coordinates/angles/hex flags/offsets,
  - build/diff summaries and log output.
- **Section headers:** Small, uppercase, muted weak text (`START`, `UTILITIES`, `RECENT PROJECTS`, `PATHS & INSTALLS`) or `ui.strong(...)` inside collapsible headers — never mix giant `ui.heading` levels inside cramped sidebars.
- **Concise, imperative copy:**
  - Buttons: `Save zone…`, `Build all`, `Check`, `Open…` (ellipsis `…` strictly when a dialog/picker opens).
  - Status/validation messages: one factual line (`check: 0 error(s), 2 warning(s)`). Never put paragraphs of prose inside main toolbars or panels; move explanations to hover tooltips (`on_hover_text`) or `docs/`.
- **Numeric suffixes:** Always display units on `DragValue` controls (`u`, `°`, `%`, `px`, `ms`, `s`).

---

## 5. Theme, Color & Iconography Rules

- **Zero hardcoded UI colors.** Every fill, border, text color, highlight, and status indicator MUST come from `self.theme.colors` (`extras::col` / `extras::col3`) or `ui.visuals()` derived from `theme.rs`.
  - OK / Pass → `colors.success`
  - Warning / Modified → `colors.warning`
  - Error / Blocked → `colors.error`
  - Active / Interactive / Accent → `colors.accent` / `ui.visuals().hyperlink_color`
- **All four built-in themes + High Contrast must pass.** In high contrast, never rely solely on color to convey state — pair colors with explicit tags (`[OK]`, `[WARN]`, `[ERR]`) or icons.
- **Icons:** Use `crate::theme::Icon` glyphs via `extras::icon_label_text` / `extras::icon_label`. Do not mix raw Unicode emojis into production UI chrome.
- **Badges / Pills:** Compact rounded chips with muted fill and semantic border/text (`codol-3.19`, `modified`, `read-only`, `0 err`).

---

## 6. Component Standards

### A. Asset Lists & Browsers
- Share `crate::app::assetlist` controls (search box with `Ctrl+F`, sort key dropdown, ascending/descending toggle).
- Never duplicate private search/sort implementations in individual tabs.

### B. Inspectors & Property Sheets
- Header row: object/asset name + semantic state pill (`modified`, `read-only`).
- Primary action row right below the header: compact icon+label buttons (`Undo`, `Redo`, `Check`, `Save zone…`).
- Inline validation: collapsible `Validation: N error(s), M warning(s)` auto-expanded only when `errs > 0 || warns > 0`; clean state collapses to one green line.

### C. 3D Viewports (Models, Maps, Effects)
- Keep the viewport maximum-area and unobstructed.
- Viewport overlays/controls (shading, wireframe, grid snap, gizmo mode) belong in a compact translucent strip along the viewport top edge or the inspector — never bury the canvas under opaque chrome.
- Selection feedback, gizmo handles, and hover highlights must use `self.theme.colors` / `self.chrome` marker roles.

### D. Empty, Loading, and Error States
- **Empty:** Short muted sentence explaining what to do next (`Click a static model, entity or brush in the view to select it.`), plus a primary action button where appropriate.
- **Loading:** Always show `ui.spinner()` (or a determinate `ProgressBar` when `total > 0`) and a concise status string (`Loading zones…`). Never freeze silently.
- **Error:** Use `colors.error` inline or a persistent error **Toast** (Ok/Warn toasts auto-expire; errors stay until dismissed). Always surface actionable context (what failed + why).

---

## 7. Interaction, Responsiveness & Performance (Hard Gates)

1. **Zero blocking I/O on the UI thread.** Directory surveys, `.ifs` extraction, archive listing, fastfile open/parse, image decoding, and builds MUST run on background threads (`mpsc` channels + `ctx.request_repaint()`).
2. **Generation-guarded async results.** Every background request tied to a root/tab/selection carries a `generation` counter or root path check so stale responses are silently discarded.
3. **Blank startup by default.** Atlas starts instantly in the Welcome / Start screen unless explicitly passed a path/project on CLI.
4. **Undo/redo integrity.** Every mutating editor gesture calls `checkpoint()` once at gesture start (drag start, button click), never per frame.
5. **Pre-save validation gate.** Destructive writes (e.g. `Save zone…`, `Build`) run `validate()` first and block on hard errors.
6. **Keyboard-first ergonomics.** Standard bindings must be consistent everywhere:
   - `Ctrl+F`: focus active list search
   - `Ctrl+Z` / `Ctrl+Y`: undo / redo
   - `Ctrl+,`: Settings
   - `F1`: Keyboard shortcuts
   - `Esc`: clear selection / cancel active drag
   - `Shift`: bypass snapping during transforms
7. **Drag & drop:** Anywhere a game folder or `atlas-project.ini` is accepted, support drag-and-drop cleanly.
8. **Window hygiene:** Floaters stay centered, collapsible disabled (`extras::floater`), and non-modal unless confirming destructive actions. Never leak orphaned background processes or leave dangling `busy` spinners when a worker channel disconnects.

---

## 8. Code Reuse & Module Structure

- Keep UI modules focused and under ~600–800 lines where practical; split oversized views (`app.rs`, `mapview.rs`, `soundtab.rs`) as shared components land.
- Share formatting/business logic between CLI and GUI (`BuildReport::summary()`, `Workspace::validate()`, `MapEdit::validate()`). Never duplicate formatting or validation code inside UI event handlers.
- Zero compiler warnings and zero clippy warnings in any newly created or modified UI module.

---

## 9. UI Change Merge Checklist

Before shipping any UI adjustment or new workspace feature, verify all 8 items:

- [ ] Fits the 4-zone shell (no global buttons in the tab strip, no duplicate pills across menu/tabs/footer).
- [ ] Zero hardcoded RGB/hex colors; checked against both Dark, Light, and High Contrast themes.
- [ ] Uses `fixed_panel_ui` for resizable panels; zero jitter across empty/loading/populated states.
- [ ] Zero blocking disk, `.ifs`, archive, or network calls on the UI thread; stale results guarded.
- [ ] Spacing adheres to the 4px grid; proportional UI font vs monospace data strictly respected.
- [ ] Clear empty, loading (spinner/progress), and error (inline/toast) states.
- [ ] Keyboard shortcuts and hover tooltips follow existing conventions; ellipsis `…` used only for dialogs.
- [ ] Compiles cleanly with zero warnings in touched files and shares logic with CLI/backend modules.
