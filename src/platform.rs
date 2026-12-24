//! OS-agnostic platform adapters and path normalization.
//!
//! Keeps desktop-integration shell calls and case-insensitive CoD asset path
//! resolution in one small boundary so the rest of Atlas stays portable across
//! Windows, Linux (Wayland/X11), and macOS (MoltenVK).

use std::path::{Component, Path, PathBuf};

/// Normalizes a virtual game/archive path to forward slashes without leading `./` or `/`.
#[must_use]
pub fn normalize_virtual_path(raw: &str) -> String {
    let mut parts = Vec::new();
    let binding = raw.replace('\\', "/");
    for seg in binding.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

/// Joins a relative forward- or back-slash asset path onto `base`, rejecting traversal/drive roots.
#[must_use]
pub fn join_safe_rel(base: &Path, rel: &str) -> Option<PathBuf> {
    let norm = rel.replace('\\', "/");
    let mut out = base.to_path_buf();
    let mut pushed = false;
    for comp in Path::new(&norm).components() {
        match comp {
            Component::Normal(seg) => {
                out.push(seg);
                pushed = true;
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    pushed.then_some(out)
}

/// Resolves `rel` beneath `root` case-insensitively on case-sensitive filesystems (Linux/macOS).
#[must_use]
pub fn resolve_case_insensitive(root: &Path, rel: &str) -> Option<PathBuf> {
    let norm = normalize_virtual_path(rel);
    if norm.is_empty() {
        return None;
    }
    let direct = join_safe_rel(root, &norm)?;
    if direct.exists() {
        return Some(direct);
    }
    let mut cur = root.to_path_buf();
    for seg in norm.split('/') {
        let next = cur.join(seg);
        if next.exists() {
            cur = next;
            continue;
        }
        let target = seg.to_ascii_lowercase();
        let found = std::fs::read_dir(&cur).ok()?.flatten().find(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.to_ascii_lowercase() == target)
        })?;
        cur = found.path();
    }
    cur.exists().then_some(cur)
}

/// Opens the directory holding `path` in the OS file manager (selecting files on Windows).
pub fn reveal_path(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = std::process::Command::new("explorer");
        if path.is_file() {
            cmd.arg(format!("/select,{}", path.display()));
        } else {
            cmd.arg(path);
        }
        let _ = cmd.spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = std::process::Command::new("open");
        if path.is_file() {
            cmd.arg("-R").arg(path);
        } else {
            cmd.arg(path);
        }
        let _ = cmd.spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let dir = if path.is_file() {
            path.parent().unwrap_or(path)
        } else {
            path
        };
        let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
    }
}

/// Short human-readable identifier for the host OS platform.
#[must_use]
pub const fn host_os() -> &'static str {
    std::env::consts::OS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_windows_and_posix_virtual_paths() {
        assert_eq!(normalize_virtual_path(r"images\foo\bar.iwi"), "images/foo/bar.iwi");
        assert_eq!(normalize_virtual_path(r"./main/../images/a.iwi"), "images/a.iwi");
        assert_eq!(normalize_virtual_path("/a//b/"), "a/b");
    }

    #[test]
    fn join_safe_rel_blocks_traversal() {
        let base = Path::new("root");
        assert_eq!(join_safe_rel(base, r"images\a.iwi"), Some(PathBuf::from("root").join("images").join("a.iwi")));
        assert_eq!(join_safe_rel(base, "../secret"), None);
        assert_eq!(join_safe_rel(base, "/abs"), None);
        assert_eq!(join_safe_rel(base, ""), None);
    }

    #[test]
    fn resolve_case_insensitive_finds_mixed_case_entry() {
        let dir = std::env::temp_dir().join(format!("atlas_plat_test_{}", std::process::id()));
        let sub = dir.join("Images");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&sub).unwrap();
        let file = sub.join("TestTex.IWI");
        std::fs::write(&file, b"IWi").unwrap();

        let hit = resolve_case_insensitive(&dir, r"images\testtex.iwi");
        assert!(hit.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
