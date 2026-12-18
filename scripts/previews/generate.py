#!/usr/bin/env python3
"""Generate optimized README preview GIFs using Atlas's ATLAS_SHOT hooks and native ffmpeg.

Requires Python 3.11+ (stdlib tomllib) and ffmpeg on PATH.
All intermediates are staged under .local/previews/ (untracked).
"""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
import tomllib
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_MANIFEST = Path(__file__).resolve().parent / "manifest.toml"


def die(msg: str) -> None:
    print(f"error: {msg}", file=sys.stderr)
    sys.exit(1)


def find_ffmpeg() -> str:
    exe = shutil.which("ffmpeg")
    if not exe:
        die("ffmpeg not found on PATH")
    return exe


def resolve_path(raw: str) -> Path:
    p = Path(raw)
    return p if p.is_absolute() else REPO_ROOT / p


def run_capture(
    atlas_bin: Path,
    game_dir: Path,
    out_png: Path,
    extra_env: dict[str, str],
    defaults: dict[str, Any],
    timeout_secs: int,
    dry_run: bool,
) -> None:
    out_png.parent.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env.setdefault("ATLAS_THEME", str(defaults.get("theme", "dark")))
    env.setdefault("ATLAS_SCALE", str(defaults.get("scale", "1.0")))
    env.update({k: str(v) for k, v in extra_env.items()})
    env["ATLAS_SHOT"] = str(out_png)

    cmd = [str(atlas_bin), str(game_dir)]
    env_preview = " ".join(f"{k}={v}" for k, v in sorted(extra_env.items()))
    print(f"  capture: {env_preview} -> {out_png.relative_to(REPO_ROOT)}")
    if dry_run:
        return

    proc = subprocess.Popen(cmd, env=env, cwd=REPO_ROOT)
    try:
        rc = proc.wait(timeout=timeout_secs)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait()
        die(f"atlas timed out after {timeout_secs}s capturing {out_png.name}")
    if rc != 0:
        die(f"atlas exited with code {rc} capturing {out_png.name}")
    if not out_png.is_file():
        die(f"expected screenshot missing: {out_png}")


def encode_slideshow(
    ffmpeg: str,
    slides: list[tuple[Path, float]],
    out_gif: Path,
    stage_dir: Path,
    width: int,
    max_colors: int,
    dither: str,
    dry_run: bool,
) -> None:
    concat_file = stage_dir / "list.txt"
    lines = ["ffconcat version 1.0"]
    for png, duration in slides:
        lines.append(f"file '{png.as_posix()}'")
        lines.append(f"duration {duration:.3f}")
    # Repeat last frame per ffconcat requirement so its duration is respected.
    if slides:
        lines.append(f"file '{slides[-1][0].as_posix()}'")

    vf = (
        f"scale={width}:-1:flags=lanczos,"
        f"split[s0][s1];"
        f"[s0]palettegen=max_colors={max_colors}:stats_mode=full:reserve_transparent=0[p];"
        f"[s1][p]paletteuse=dither={dither}:diff_mode=rectangle"
    )
    cmd = [
        ffmpeg,
        "-y",
        "-f",
        "concat",
        "-safe",
        "0",
        "-i",
        str(concat_file),
        "-vf",
        vf,
        "-fps_mode",
        "vfr",
        "-loop",
        "0",
        str(out_gif),
    ]
    print(f"  ffmpeg:  {' '.join(cmd)}")
    if dry_run:
        return
    stage_dir.mkdir(parents=True, exist_ok=True)
    concat_file.write_text("\n".join(lines) + "\n", encoding="utf-8")
    out_gif.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(cmd, check=True)


def encode_sequence(
    ffmpeg: str,
    frame_pattern: Path,
    out_gif: Path,
    width: int,
    fps: int,
    max_colors: int,
    dither: str,
    dry_run: bool,
) -> None:
    vf = (
        f"mpdecimate=hi=64*12:lo=64*5:frac=0.33,setpts=N/FRAME_RATE/TB,"
        f"fps={fps},scale={width}:-1:flags=lanczos,"
        f"split[s0][s1];"
        f"[s0]palettegen=max_colors={max_colors}:stats_mode=diff:reserve_transparent=0[p];"
        f"[s1][p]paletteuse=dither={dither}:diff_mode=rectangle"
    )
    cmd = [
        ffmpeg,
        "-y",
        "-framerate",
        str(fps),
        "-i",
        str(frame_pattern),
        "-vf",
        vf,
        "-loop",
        "0",
        str(out_gif),
    ]
    print(f"  ffmpeg:  {' '.join(cmd)}")
    if dry_run:
        return
    out_gif.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(cmd, check=True)


def check_budget(out_gif: Path, max_bytes: int | None, dry_run: bool) -> None:
    if dry_run:
        return
    size = out_gif.stat().st_size
    mb = size / (1024 * 1024)
    if max_bytes is not None and size > max_bytes:
        limit_mb = max_bytes / (1024 * 1024)
        die(f"{out_gif.name} is {mb:.2f} MiB, exceeding budget of {limit_mb:.2f} MiB")
    limit_str = f" / {max_bytes / (1024 * 1024):.2f} MiB" if max_bytes else ""
    print(f"  ok:      {out_gif.relative_to(REPO_ROOT)} ({mb:.2f} MiB{limit_str})")


def main() -> None:
    ap = argparse.ArgumentParser(description="Generate README preview GIFs via Atlas + native ffmpeg.")
    ap.add_argument("--manifest", type=Path, default=DEFAULT_MANIFEST)
    ap.add_argument("--atlas", type=Path, help="Override path to atlas executable.")
    ap.add_argument("--game", type=Path, help="Override game directory for all targets.")
    ap.add_argument("--only", action="append", default=[], help="Target id(s) to generate.")
    ap.add_argument("--skip-capture", action="store_true", help="Re-encode existing PNGs in .local/previews/.")
    ap.add_argument("--dry-run", action="store_true", help="Print commands without executing them.")
    args = ap.parse_args()

    manifest = tomllib.loads(args.manifest.read_text(encoding="utf-8"))
    defaults = manifest.get("defaults", {})
    targets = manifest.get("targets", [])
    if args.only:
        wanted = set(args.only)
        targets = [t for t in targets if t["id"] in wanted]
        if not targets:
            die(f"no targets matched --only {sorted(wanted)}")

    ffmpeg = "ffmpeg" if args.dry_run else find_ffmpeg()
    atlas_bin = args.atlas or resolve_path(defaults.get("atlas_bin", "target/release/atlas.exe"))
    staging_root = resolve_path(defaults.get("staging_dir", ".local/previews"))
    out_root = resolve_path(defaults.get("out_dir", "docs/images"))
    timeout_secs = int(defaults.get("timeout_secs", 90))

    if not args.dry_run and not args.skip_capture and not atlas_bin.is_file():
        die(f"atlas binary not found: {atlas_bin} (run `cargo build --release` or pass --atlas)")

    for target in targets:
        tid = target["id"]
        kind = target["kind"]
        stage_dir = staging_root / tid
        out_gif = out_root / target["output"]
        width = int(target.get("width", 960))
        max_colors = int(target.get("max_colors", 128))
        dither = str(target.get("dither", "bayer:bayer_scale=3"))
        max_bytes = target.get("max_bytes")

        print(f"[{tid}] ({kind}) -> {out_gif.relative_to(REPO_ROOT)}")

        game_dir = args.game
        if game_dir is None and not args.skip_capture:
            env_name = target.get("game_env")
            val = os.environ.get(env_name) if env_name else None
            if val:
                game_dir = Path(val)
            elif not args.dry_run:
                die(f"target '{tid}' needs --game or ${env_name} set")
            else:
                game_dir = Path(f"<${env_name or 'GAME'}>")

        if kind == "slideshow":
            slides: list[tuple[Path, float]] = []
            for s in target.get("slides", []):
                png = stage_dir / f"{s['name']}.png"
                if not args.skip_capture:
                    assert game_dir is not None
                    run_capture(atlas_bin, game_dir, png, s.get("env", {}), defaults, timeout_secs, args.dry_run)
                slides.append((png, float(s.get("duration", 2.0))))
            encode_slideshow(ffmpeg, slides, out_gif, stage_dir, width, max_colors, dither, args.dry_run)

        elif kind == "orbit":
            fps = int(target.get("fps", 8))
            frames = int(target.get("frames", 24))
            yaw_start = float(target.get("yaw_start", 0.0))
            yaw_step = float(target.get("yaw_step", 15.0))
            base_env = dict(target.get("env", {}))
            base_view = base_env.get("ATLAS_VIEW", "")

            for i in range(frames):
                png = stage_dir / f"frame_{i:04d}.png"
                if not args.skip_capture:
                    assert game_dir is not None
                    yaw = yaw_start + i * yaw_step
                    env = dict(base_env)
                    env["ATLAS_VIEW"] = f"{base_view},yaw={yaw:.1f}" if base_view else f"yaw={yaw:.1f}"
                    run_capture(atlas_bin, game_dir, png, env, defaults, timeout_secs, args.dry_run)
            encode_sequence(ffmpeg, stage_dir / "frame_%04d.png", out_gif, width, fps, max_colors, dither, args.dry_run)

        elif kind == "sequence":
            fps = int(target.get("fps", 12))
            frames = int(target.get("frames", 24))
            interval_ms = int(target.get("interval_ms", round(1000 / fps)))
            delay_ms = int(target.get("delay_ms", 100))
            extra_env = dict(target.get("env", {}))
            if not args.skip_capture:
                assert game_dir is not None
                stage_dir.mkdir(parents=True, exist_ok=True)
                env = os.environ.copy()
                env.setdefault("ATLAS_THEME", str(defaults.get("theme", "dark")))
                env.setdefault("ATLAS_SCALE", str(defaults.get("scale", "1.0")))
                env.update({k: str(v) for k, v in extra_env.items()})
                env["ATLAS_SHOT"] = str(stage_dir)
                env["ATLAS_SHOT_FRAMES"] = str(frames)
                env["ATLAS_SHOT_INTERVAL_MS"] = str(interval_ms)
                env["ATLAS_SHOT_DELAY_MS"] = str(delay_ms)
                env_preview = " ".join(f"{k}={v}" for k, v in sorted(extra_env.items()))
                print(
                    f"  capture: {env_preview} ({frames} frames @ {interval_ms}ms, delay {delay_ms}ms)"
                    f" -> {stage_dir.relative_to(REPO_ROOT)}"
                )
                if not args.dry_run:
                    proc = subprocess.Popen([str(atlas_bin), str(game_dir)], env=env, cwd=REPO_ROOT)
                    try:
                        rc = proc.wait(timeout=timeout_secs)
                    except subprocess.TimeoutExpired:
                        proc.kill()
                        proc.wait()
                        die(f"atlas timed out after {timeout_secs}s capturing sequence '{tid}'")
                    if rc != 0:
                        die(f"atlas exited with code {rc} capturing sequence '{tid}'")
            encode_sequence(ffmpeg, stage_dir / "frame_%04d.png", out_gif, width, fps, max_colors, dither, args.dry_run)

        else:
            die(f"unknown target kind '{kind}' in target '{tid}'")

        check_budget(out_gif, int(max_bytes) if max_bytes is not None else None, args.dry_run)


if __name__ == "__main__":
    main()
