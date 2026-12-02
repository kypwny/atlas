//! Bink / Bink 2 (`.bik`, `.bk2`) movie discovery, header inspection, and export.
//!
//! Mirrors Saluki's `movies/` asset class offline: scans loose game folders
//! (`raw/video`, `main/video`, `video`, root) and reads the Bink header for
//! codec version, dimensions, frame count, and frame rate.

use anyhow::{Context, Result};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct MovieInfo {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub frames: u32,
    pub fps: f32,
}

/// Parses a Bink 1 (`BIK*`) or Bink 2 (`KB2*`) 40-byte header.
pub fn parse_bink_header(head: &[u8]) -> Option<(String, u32, u32, u32, f32)> {
    if head.len() < 36 {
        return None;
    }
    let tag = &head[..4];
    if !tag.starts_with(b"BIK") && !tag.starts_with(b"KB2") {
        return None;
    }
    let codec = String::from_utf8_lossy(tag).into_owned();
    let u32le = |o: usize| u32::from_le_bytes(head[o..o + 4].try_into().unwrap());
    let frames = u32le(8);
    let width = u32le(20);
    let height = u32le(24);
    let fps_num = u32le(28);
    let fps_den = u32le(32).max(1);
    let fps = fps_num as f32 / fps_den as f32;
    Some((codec, width, height, frames, fps))
}

/// Discovers all `.bik` and `.bk2` movies under a game folder.
pub fn discover(root: &Path) -> Vec<MovieInfo> {
    let mut dirs = vec![root.to_path_buf()];
    for sub in ["raw/video", "main/video", "video", "zone", "zone/all", "main"] {
        dirs.push(root.join(sub));
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for d in dirs {
        if !d.is_dir() {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_file() {
                continue;
            }
            let is_bik = p.extension().is_some_and(|x| x.eq_ignore_ascii_case("bik") || x.eq_ignore_ascii_case("bk2"));
            if !is_bik {
                continue;
            }
            let canon = p.canonicalize().unwrap_or_else(|_| p.clone());
            if !seen.insert(canon) {
                continue;
            }
            let size = e.metadata().map(|m| m.len()).unwrap_or(0);
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let mut head = [0u8; 40];
            let (codec, width, height, frames, fps) = File::open(&p)
                .ok()
                .and_then(|mut f| f.read_exact(&mut head).ok())
                .and_then(|_| parse_bink_header(&head))
                .unwrap_or_else(|| ("unknown".into(), 0, 0, 0, 0.0));
            out.push(MovieInfo { name, path: p, size, codec, width, height, frames, fps });
        }
    }
    out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    out
}

/// Copies discovered `.bik`/`.bk2` movies into `out_dir` and writes a `movies.json` manifest.
pub fn export_all(root: &Path, out_dir: &Path) -> Result<usize> {
    let movies = discover(root);
    std::fs::create_dir_all(out_dir).with_context(|| out_dir.display().to_string())?;
    let mut manifest = Vec::new();
    for m in &movies {
        let dest = out_dir.join(&m.name);
        std::fs::copy(&m.path, &dest).with_context(|| format!("copying {}", m.path.display()))?;
        manifest.push(serde_json::json!({
            "name": m.name,
            "codec": m.codec,
            "width": m.width,
            "height": m.height,
            "frames": m.frames,
            "fps": m.fps,
            "size": m.size,
        }));
    }
    let json = serde_json::to_vec_pretty(&manifest)?;
    std::fs::write(out_dir.join("movies.json"), json)?;
    Ok(movies.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bink1_header() {
        let mut h = [0u8; 40];
        h[0..4].copy_from_slice(b"BIKi");
        h[8..12].copy_from_slice(&300u32.to_le_bytes());
        h[20..24].copy_from_slice(&1280u32.to_le_bytes());
        h[24..28].copy_from_slice(&720u32.to_le_bytes());
        h[28..32].copy_from_slice(&30000u32.to_le_bytes());
        h[32..36].copy_from_slice(&1000u32.to_le_bytes());
        let (codec, w, hgt, frames, fps) = parse_bink_header(&h).unwrap();
        assert_eq!((codec.as_str(), w, hgt, frames), ("BIKi", 1280, 720, 300));
        assert!((fps - 30.0).abs() < 0.01);
    }

    #[test]
    fn discovers_real_movies_when_present() {
        let p = Path::new(r"d:\Games\ghosts_game_files");
        if p.is_dir() {
            let list = discover(p);
            assert!(!list.is_empty(), "expected .bik movies in ghosts_game_files");
        }
    }
}
