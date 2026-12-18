# Preview & Showcase GIF Guidelines

Strict, enforceable standards for generating UI and feature previews (`docs/images/*`) for `README.md`.

## 1. Non-Negotiable Rules (Merge Gates)

- **Manifest-driven only.** No manual screen recordings or ad-hoc crops. Every asset in `docs/images/` must trace back to an entry in [scripts/previews/manifest.toml](../scripts/previews/manifest.toml) built by [scripts/previews/generate.py](../scripts/previews/generate.py).
- **Isolated defaults.** Atlas automatically skips loading user `atlas.ini` when `ATLAS_SHOT` is set. Pin theme and scale explicitly via `ATLAS_THEME` and `ATLAS_SCALE` in the manifest.
- **Settle-gated capture.** Never rely on blind `sleep` calls. Atlas's `ATLAS_SHOT` hook waits until `is_busy()` is false across the active tab and its settle timer elapses before requesting a screenshot via `ctx.request_screenshot`.
- **Occlusion-free sequences.** For animated UI/FX loops, prefer `kind = "sequence"` in `manifest.toml`, which drives Atlas's built-in `ATLAS_SHOT_FRAMES` hook directly from the `egui`/`wgpu` framebuffer (avoiding `gdigrab` foreground-window occlusion):
  - `ATLAS_SHOT=<dir>` — directory receiving `frame_0000.png`..`frame_{N-1}.png`
  - `ATLAS_SHOT_FRAMES=<N>` — number of frames to capture before exiting (default `1`)
  - `ATLAS_SHOT_INTERVAL_MS=<MS>` — minimum interval between captures (default `83`, ~12 fps)
  - `ATLAS_SHOT_DELAY_MS=<MS>` — settle delay after `is_busy()` clears before frame 0 (default `800`)
- **Untracked staging.** Raw PNGs, intermediate frames, `ffconcat` lists, and palettes live strictly in `.local/previews/` (gitignored). Only final optimized deliverables are committed to `docs/images/`.
- **Clean process teardown.** Every Atlas launch runs with a hard timeout; orphaned processes are terminated before moving to the next shot.
- **Evidence discipline.** Do not commit raw retail textures/audio or local user paths into `docs/`. Every `README.md` image requires descriptive `alt` text matching the current UI shell in [ui-guidelines.md](ui-guidelines.md).

## 2. Size & Format Budgets

| Asset Class | Target Width | FPS / Timing | Max Colors | Max Size |
|---|---|---|---|---|
| Hero slideshow (`showcase.gif`) | `960 px` | `ffconcat` VFR (`1.8–2.5 s` / slide) | `192` | `2.5 MB` |
| Feature loop (`*.gif`) | `800–960 px` | `10–15 fps`, `≤ 10 s` loop | `128` | `1.5 MB` |
| Static screenshot (`*.png`) | `1280 px` | n/a | RGBA8 / indexed | `1.0 MB` |

Exceeding a budget fails `generate.py` with a non-zero exit code.

## 3. Native `ffmpeg` Encoding Standards

### Animated UI / 3D Loop (default)
```bash
ffmpeg -y -framerate 12 -i ".local/previews/<name>/frame_%04d.png" \
  -vf "mpdecimate=hi=64*12:lo=64*5:frac=0.33,setpts=N/FRAME_RATE/TB,fps=12,scale=960:-1:flags=lanczos,split[s0][s1];[s0]palettegen=max_colors=128:stats_mode=diff:reserve_transparent=0[p];[s1][p]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle" \
  -loop 0 "docs/images/<name>.gif"
```

- **`stats_mode=diff`**: focuses palette entries on changing pixels (3D viewport, gizmos, audio visualizer) rather than static chrome.
- **`reserve_transparent=0`**: reclaims the unused transparent palette slot for opaque app frames.
- **`dither=bayer:bayer_scale=3`**: temporally stable ordered dithering that compresses far better than error diffusion (`sierra2_4a` / `floyd_steinberg`). Use `dither=none` for pure flat UI captures.
- **`diff_mode=rectangle`**: encodes only the changed bounding rectangle per frame.
- **`mpdecimate`**: removes near-duplicate static frames automatically.

### Slideshow (`showcase.gif`)
Use an `ffconcat version 1.0` list with `-fps_mode vfr` and `stats_mode=full`:
```bash
ffmpeg -y -f concat -safe 0 -i ".local/previews/showcase/list.txt" \
  -vf "scale=960:-1:flags=lanczos,split[s0][s1];[s0]palettegen=max_colors=192:stats_mode=full:reserve_transparent=0[p];[s1][p]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle" \
  -fps_mode vfr -loop 0 "docs/images/showcase.gif"
```

### Real-Time `gdigrab` Fallback (Windows, only when sequence hooks aren't wired)
Capture to a fast intermediate `.mkv` first, then run the two-pass GIF pipeline separately:
```bash
ffmpeg -y -f gdigrab -framerate 15 -t 6 -i title="atlas" -pix_fmt rgb24 ".local/previews/raw.mkv"
```

## 4. Usage

```bash
# Preview what would run without launching Atlas or ffmpeg
python scripts/previews/generate.py --dry-run

# Generate showcase.gif using your local CoDOL 3.19 install
python scripts/previews/generate.py --only showcase --game "$CODOL_TEST_319"

# Re-encode GIFs from already-captured PNGs in .local/previews/
python scripts/previews/generate.py --only showcase --skip-capture
```

See [manifest.toml](../scripts/previews/manifest.toml) for all defined targets and existing `ATLAS_*` hook mappings.
