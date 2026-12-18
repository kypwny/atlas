//! Manifest-driven zone builder for Atlas SDK projects (CoD Online first).
//!
//! Parses `.zone` / `.csv` manifests from `zone_source/`, applies optional `.map` edits onto a
//! stock `base_zone` through [`super::mapwrite`], runs pre-save and post-build validation via
//! [`super::backend`], packs `raw/` overrides into an `.iwd` when enabled, and optionally copies
//! build outputs to `stage_dir` (never modifying the read-only `base_game` installation).

use super::backend::{self, PreSaveReport, ZoneDiff};
use super::{export, fastfile, mapsrc, mapwrite, Zone};
use crate::iwd;
use crate::project::{BuildTarget, TargetGame, Workspace};
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

/// One typed asset entry in a `.zone` manifest (e.g. `rawfile,maps/mp/foo.gsc`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetRef {
    pub kind: String,
    pub name: String,
    pub line: usize,
}

/// Parsed `.zone` / `.csv` build manifest.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ZoneManifest {
    /// Optional `>game,<id>` directive.
    pub game: Option<String>,
    /// Optional `>iwd,<name>` directives.
    pub iwds: Vec<String>,
    /// Optional `>include,<manifest>` directives.
    pub includes: Vec<String>,
    /// `ignore,<name>` entries.
    pub ignores: Vec<String>,
    /// Typed asset lines (`<kind>,<name>`).
    pub assets: Vec<AssetRef>,
}

impl ZoneManifest {
    /// Parses a `.zone` / `.csv` manifest string.
    pub fn parse(text: &str) -> Result<Self> {
        let mut out = ZoneManifest::default();
        for (idx, raw) in text.lines().enumerate() {
            let line_no = idx + 1;
            let trimmed = raw.trim();
            if trimmed.is_empty()
                || trimmed.starts_with("//")
                || trimmed.starts_with('#')
                || trimmed.starts_with(';')
            {
                continue;
            }
            if let Some(dir) = trimmed.strip_prefix('>') {
                let (key, val) = match dir.split_once(',') {
                    Some((k, v)) => (k.trim().to_ascii_lowercase(), v.trim().to_string()),
                    None => (dir.trim().to_ascii_lowercase(), String::new()),
                };
                match key.as_str() {
                    "game" => {
                        if val.is_empty() {
                            bail!("line {line_no}: >game directive requires a target name");
                        }
                        out.game = Some(val);
                    }
                    "iwd" if !val.is_empty() => out.iwds.push(val),
                    "include" if !val.is_empty() => out.includes.push(val),
                    _ => {}
                }
                continue;
            }

            let Some((kind, name)) = trimmed.split_once(',') else {
                bail!("line {line_no}: expected 'kind,name' or directive, got '{trimmed}'");
            };
            let (kind, name) = (kind.trim(), name.trim());
            if kind.is_empty() || name.is_empty() {
                bail!("line {line_no}: empty kind or name in '{trimmed}'");
            }
            if kind.eq_ignore_ascii_case("ignore") {
                out.ignores.push(name.to_string());
            } else {
                out.assets.push(AssetRef {
                    kind: kind.to_ascii_lowercase(),
                    name: name.to_string(),
                    line: line_no,
                });
            }
        }
        Ok(out)
    }
}

/// Options controlling a target build.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BuildOptions {
    /// Copy built outputs into `project.stage_dir` when configured.
    pub stage: bool,
    /// Validate and plan everything without writing output files.
    pub dry_run: bool,
}

/// Outcome of building one project target.
#[derive(Clone, Debug, Default)]
pub struct BuildReport {
    pub target: String,
    pub manifest_assets: usize,
    pub manifest_ignores: usize,
    pub zone_out: Option<PathBuf>,
    pub iwd_out: Option<PathBuf>,
    pub iwd_files: usize,
    pub staged: Vec<PathBuf>,
    pub pre_validation: Option<PreSaveReport>,
    pub post_validation: Option<PreSaveReport>,
    pub diff: Option<ZoneDiff>,
    pub notes: Vec<String>,
}

impl BuildReport {
    /// Human-readable multi-line build summary shared by the CLI and Project Workspace GUI.
    pub fn summary(&self) -> String {
        let mut out = format!(
            "target '{}': {} manifest asset(s), {} ignore(s)",
            self.target, self.manifest_assets, self.manifest_ignores
        );
        if let Some(z) = &self.zone_out {
            out.push_str(&format!("\n  zone: {}", z.display()));
        }
        if let Some(iwd) = &self.iwd_out {
            out.push_str(&format!("\n  iwd:  {} ({} file(s))", iwd.display(), self.iwd_files));
        }
        if let Some(diff) = &self.diff {
            out.push_str(&format!(
                "\n  diff: {:+} bytes, {:+} assets, strings {} -> {}",
                diff.byte_delta(),
                diff.asset_delta(),
                diff.stock_strings,
                diff.built_strings
            ));
        }
        for s in &self.staged {
            out.push_str(&format!("\n  staged: {}", s.display()));
        }
        for n in &self.notes {
            out.push_str(&format!("\n  note: {n}"));
        }
        out
    }
}

/// Builds a single named target inside `ws` (or the sole/first target if `name` is `None`).
pub fn build_target(ws: &Workspace, name: Option<&str>, opts: BuildOptions) -> Result<BuildReport> {
    let tgt = match name {
        Some(n) => ws
            .project
            .targets
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(n))
            .with_context(|| format!("unknown target '{n}' in project '{}'", ws.project.name))?,
        None => ws
            .project
            .targets
            .first()
            .with_context(|| format!("project '{}' has no build targets", ws.project.name))?,
    };
    build_one(ws, tgt, opts)
}

/// Builds every target declared in `ws`.
pub fn build_all(ws: &Workspace, opts: BuildOptions) -> Result<Vec<BuildReport>> {
    if ws.project.targets.is_empty() {
        bail!("project '{}' has no build targets", ws.project.name);
    }
    let mut reports = Vec::with_capacity(ws.project.targets.len());
    for tgt in &ws.project.targets {
        reports.push(build_one(ws, tgt, opts)?);
    }
    Ok(reports)
}

fn build_one(ws: &Workspace, tgt: &BuildTarget, opts: BuildOptions) -> Result<BuildReport> {
    let manifest_path = ws.resolve(&tgt.manifest);
    let manifest_text = std::fs::read_to_string(&manifest_path)
        .with_context(|| format!("reading manifest {}", manifest_path.display()))?;
    let manifest = ZoneManifest::parse(&manifest_text)
        .with_context(|| format!("parsing manifest {}", manifest_path.display()))?;

    let mut report = BuildReport {
        target: tgt.name.clone(),
        manifest_assets: manifest.assets.len(),
        manifest_ignores: manifest.ignores.len(),
        ..Default::default()
    };

    if let Some(mgame) = &manifest.game
        && let Some(parsed) = TargetGame::from_code(mgame)
        && parsed != ws.project.target
    {
        report.notes.push(format!(
            "manifest >game,{mgame} differs from project target '{}'",
            ws.project.target.code()
        ));
    }

    if !opts.dry_run {
        std::fs::create_dir_all(ws.build_dir())
            .with_context(|| format!("creating {}", ws.build_dir().display()))?;
    }

    // 1. Build fastfile when a base_zone is declared.
    if let Some(base_zone_name) = &tgt.base_zone {
        let base_game = ws
            .project
            .base_game
            .as_deref()
            .context("base_game must be set to build a target with base_zone")?;
        let backend = backend::backend_for(ws.project.target).with_context(|| {
            format!(
                "no TargetBackend writer implemented yet for '{}'",
                ws.project.target.code()
            )
        })?;
        if !backend.capabilities().write_map_edits {
            bail!(
                "backend '{}' does not support zone writing yet",
                ws.project.target.code()
            );
        }

        let key = export::find_key(base_game)?;
        let zone_path = export::zone_files(base_game)
            .into_iter()
            .find(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(base_zone_name))
            })
            .with_context(|| {
                format!(
                    "base_zone '{base_zone_name}' not found under {}",
                    base_game.display()
                )
            })?;

        let opened = fastfile::open(&zone_path, &key)?;
        let stock_zone = Zone::from_image(opened.version, opened.image)?;
        let stem = zone_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();

        let out_image = if let Some(map_rel) = &tgt.map {
            let map_path = ws.resolve(map_rel);
            let map_text = std::fs::read_to_string(&map_path)
                .with_context(|| format!("reading map {}", map_path.display()))?;
            let orig = mapsrc::read(&stock_zone, &stem)?;
            let edited = mapsrc::parse_map(&map_text)?;
            let pre = backend.validate_map(&edited);
            let pre_errors = pre.errors();
            report.pre_validation = Some(pre);
            if pre_errors > 0 {
                bail!("map pre-save validation failed with {pre_errors} error(s)");
            }
            let (plan, image) = mapwrite::build(&stock_zone, opened.version, &orig, &edited)?;
            report.notes.push(format!(
                "map edits: {} static model(s), {} collision record(s), entities {}",
                plan.models_changed,
                plan.collision_changed,
                if plan.entities_changed { "changed" } else { "unchanged" }
            ));
            for n in plan.notes {
                report.notes.push(n);
            }
            image
        } else {
            stock_zone.data.clone()
        };

        let built_zone = Zone::from_image(opened.version, out_image.clone())?;
        let post = backend.validate_zone(&built_zone);
        let post_errors = post.errors();
        report.post_validation = Some(post);
        report.diff = Some(backend.diff_zones(&stock_zone, &built_zone));
        if post_errors > 0 {
            bail!("post-build zone validation failed with {post_errors} error(s)");
        }

        let out_path = ws.build_dir().join(format!("{}.ff", tgt.name));
        if !opts.dry_run {
            let mut container = opened.container.clone();
            container.signed = false;
            let sealed = fastfile::seal(&out_image, opened.version, &container)?;
            std::fs::write(&out_path, sealed)
                .with_context(|| format!("writing {}", out_path.display()))?;
        }
        report.zone_out = Some(out_path);
    } else if !manifest.assets.is_empty() {
        report.notes.push(format!(
            "{} manifest asset(s) parsed; set base_zone to patch a stock zone (standalone CoDOL linking is queued next)",
            manifest.assets.len()
        ));
    }

    // 2. Pack raw/ overrides into an .iwd when requested.
    if tgt.pack_iwd {
        let raw_dir = ws.raw_dir();
        if raw_dir.is_dir() {
            let entries = iwd::add_dir(&raw_dir, &iwd::AddOptions::default())?;
            if !entries.is_empty() {
                let iwd_path = ws.build_dir().join(format!("{}.iwd", tgt.name));
                report.iwd_files = entries.len();
                if !opts.dry_run {
                    iwd::write(&entries, &iwd_path, iwd::WriteOptions::default())?;
                }
                report.iwd_out = Some(iwd_path);
            } else {
                report.notes.push("pack_iwd enabled, but raw/ is empty".to_string());
            }
        } else {
            report.notes.push(format!(
                "pack_iwd enabled, but raw/ directory is missing ({})",
                raw_dir.display()
            ));
        }
    }

    // 3. Stage outputs if requested.
    if opts.stage {
        let stage_dir = ws
            .project
            .stage_dir
            .as_deref()
            .context("--stage requires [project] stage_dir to be configured")?;
        if let Some(base) = ws.project.base_game.as_deref()
            && same_dir(stage_dir, base)
        {
            bail!("refusing to stage into read-only base_game directory");
        }
        if !opts.dry_run {
            std::fs::create_dir_all(stage_dir)
                .with_context(|| format!("creating {}", stage_dir.display()))?;
        }
        for src in report.zone_out.iter().chain(report.iwd_out.iter()) {
            let Some(fname) = src.file_name() else { continue };
            let dst = stage_dir.join(fname);
            if !opts.dry_run {
                std::fs::copy(src, &dst)
                    .with_context(|| format!("staging {} -> {}", src.display(), dst.display()))?;
            }
            report.staged.push(dst);
        }
    }

    Ok(report)
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a
            .to_string_lossy()
            .replace('\\', "/")
            .eq_ignore_ascii_case(&b.to_string_lossy().replace('\\', "/")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::TargetKind;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("atlas_linker_test_{tag}_{}_{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn parses_zone_manifest_directives_and_assets() {
        let text = "\
// Header comment
>game,codol-3.19
>iwd,custom_assets
>include,common_overrides.zone
ignore,rawfile,maps/mp/skip.gsc
rawfile,maps/mp/mp_custom.gsc
xmodel,prop_barrel
weapon,ak47
# Another comment
";
        let m = ZoneManifest::parse(text).unwrap();
        assert_eq!(m.game.as_deref(), Some("codol-3.19"));
        assert_eq!(m.iwds, vec!["custom_assets"]);
        assert_eq!(m.includes, vec!["common_overrides.zone"]);
        assert_eq!(m.ignores, vec!["rawfile,maps/mp/skip.gsc"]);
        assert_eq!(m.assets.len(), 3);
        assert_eq!(m.assets[0].kind, "rawfile");
        assert_eq!(m.assets[0].name, "maps/mp/mp_custom.gsc");
    }

    #[test]
    fn rejects_malformed_manifest_lines() {
        assert!(ZoneManifest::parse("just_a_token\n").is_err());
        assert!(ZoneManifest::parse(",missing_kind\n").is_err());
        assert!(ZoneManifest::parse(">game,\n").is_err());
    }

    #[test]
    fn build_target_packs_raw_iwd_and_stages_safely() {
        let root = temp_dir("build");
        let stage = temp_dir("stage");
        let base = temp_dir("base");
        std::fs::create_dir_all(&base).unwrap();

        let mut ws = Workspace::init(&root, "iwd_demo", TargetGame::Codol319, Some(base.clone()), Some(stage.clone())).unwrap();
        std::fs::create_dir_all(ws.raw_dir().join("maps/mp")).unwrap();
        std::fs::write(ws.raw_dir().join("maps/mp/test.gsc"), "init() {}\n").unwrap();
        ws.add_target(BuildTarget {
            name: "my_mod".into(),
            kind: TargetKind::Mod,
            manifest: PathBuf::from("zone_source/my_mod.zone"),
            map: None,
            base_zone: None,
            pack_iwd: true,
        })
        .unwrap();
        ws.save().unwrap();

        // Dry run writes nothing
        let dry = build_target(&ws, Some("my_mod"), BuildOptions { stage: true, dry_run: true }).unwrap();
        assert_eq!(dry.iwd_files, 1);
        assert!(!ws.build_dir().join("my_mod.iwd").exists());
        assert!(!stage.join("my_mod.iwd").exists());

        // Real build creates build/my_mod.iwd and stages it
        let real = build_target(&ws, Some("my_mod"), BuildOptions { stage: true, dry_run: false }).unwrap();
        assert_eq!(real.iwd_files, 1);
        assert!(ws.build_dir().join("my_mod.iwd").is_file());
        assert!(stage.join("my_mod.iwd").is_file());

        // Refuses to stage into read-only base_game
        ws.project.stage_dir = Some(base.clone());
        assert!(build_target(&ws, Some("my_mod"), BuildOptions { stage: true, dry_run: false }).is_err());

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&stage);
        let _ = std::fs::remove_dir_all(&base);
    }
}
