//! SDK project and workspace model (`atlas-project.ini`).
//!
//! An Atlas project ties together mapping, asset porting, and zone building for one target title
//! (Call of Duty Online first, with the same layout extending to IW3, IW4, IW5, and T6).
//!
//! On-disk layout:
//! - `atlas-project.ini` — human-readable, Git-friendly manifest using [`crate::ini::Ini`]
//! - `maps/` — Radiant `.map` sources, prefabs, and editor documents
//! - `zone_source/` — `.zone` / `.csv` build manifests
//! - `raw/` — local overrides (scripts, menus, images, models, sounds, localized strings)
//! - `ported/` — ported assets and remap tables (e.g. `techsets.ini`)
//! - `build/` — built fastfiles, `.iwd` archives, and staging outputs (gitignored by default)
//!
//! Base game and porting-source installs are always read-only; Atlas never modifies game files.

use crate::ini::Ini;
use anyhow::{Context, Result, bail};
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};

/// Manifest filename inside a project workspace root.
pub const PROJECT_FILE: &str = "atlas-project.ini";

/// Portable unencrypted ZIP/Deflate project archive extension.
pub const PROJECT_ARCHIVE_EXT: &str = "atlasproj";

/// Current manifest schema version.
pub const SCHEMA_VERSION: u32 = 1;

/// Target game and build that an Atlas project compiles and stages for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TargetGame {
    #[default]
    Codol319,
    CodolQa,
    Iw3,
    Iw4,
    Iw5,
    T6,
}

impl TargetGame {
    pub const ALL: [TargetGame; 6] = [
        TargetGame::Codol319,
        TargetGame::CodolQa,
        TargetGame::Iw3,
        TargetGame::Iw4,
        TargetGame::Iw5,
        TargetGame::T6,
    ];

    pub fn code(self) -> &'static str {
        match self {
            TargetGame::Codol319 => "codol-3.19",
            TargetGame::CodolQa => "codol-qa",
            TargetGame::Iw3 => "iw3",
            TargetGame::Iw4 => "iw4",
            TargetGame::Iw5 => "iw5",
            TargetGame::T6 => "t6",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "codol" | "codol-3.19" | "codol319" | "3.19" => Some(TargetGame::Codol319),
            "codol-qa" | "codolqa" | "qa" => Some(TargetGame::CodolQa),
            "iw3" | "cod4" => Some(TargetGame::Iw3),
            "iw4" | "mw2" | "iw4x" => Some(TargetGame::Iw4),
            "iw5" | "mw3" => Some(TargetGame::Iw5),
            "t6" | "bo2" => Some(TargetGame::T6),
            _ => None,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            TargetGame::Codol319 => "Call of Duty Online (3.19)",
            TargetGame::CodolQa => "Call of Duty Online (QA 3.3.3.3)",
            TargetGame::Iw3 => "Call of Duty 4 (IW3)",
            TargetGame::Iw4 => "Modern Warfare 2 (IW4)",
            TargetGame::Iw5 => "Modern Warfare 3 (IW5)",
            TargetGame::T6 => "Black Ops II (T6)",
        }
    }

    pub fn is_codol(self) -> bool {
        matches!(self, TargetGame::Codol319 | TargetGame::CodolQa)
    }

    /// Stock base zones assumed to be loaded at runtime so linkers/porters avoid duplicating stock assets.
    pub fn default_base_zones(self) -> &'static [&'static str] {
        match self {
            TargetGame::Codol319 | TargetGame::CodolQa => &["code_post_gfx_mp", "common_mp"],
            TargetGame::Iw3 | TargetGame::Iw4 | TargetGame::Iw5 => &["code_post_gfx_mp", "common_mp"],
            TargetGame::T6 => &["code_post_gfx_mp", "common_mp", "patch_mp"],
        }
    }
}

impl fmt::Display for TargetGame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// Relative workspace subdirectories inside a project root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectPaths {
    pub maps: PathBuf,
    pub zone_source: PathBuf,
    pub raw: PathBuf,
    pub ported: PathBuf,
    pub build: PathBuf,
}

impl Default for ProjectPaths {
    fn default() -> Self {
        Self {
            maps: PathBuf::from("maps"),
            zone_source: PathBuf::from("zone_source"),
            raw: PathBuf::from("raw"),
            ported: PathBuf::from("ported"),
            build: PathBuf::from("build"),
        }
    }
}

impl ProjectPaths {
    pub fn all_dirs(&self) -> [(&'static str, &Path); 5] {
        [
            ("maps", self.maps.as_path()),
            ("zone_source", self.zone_source.as_path()),
            ("raw", self.raw.as_path()),
            ("ported", self.ported.as_path()),
            ("build", self.build.as_path()),
        ]
    }
}

/// A read-only game installation used as an asset source for porting into the project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceInstall {
    /// Short unique identifier (e.g. `mw2`, `cod4`, `bo2`).
    pub id: String,
    /// Source title tag (e.g. `iw4`, `iw3`, `iw5`, `t6`, `iw6`, `iw7`, `s1`, `codol-qa`).
    pub game: String,
    /// Read-only path to the owned game installation.
    pub path: PathBuf,
    /// Disabled sources are kept in the manifest without being scanned or failing checks.
    pub enabled: bool,
}

/// What kind of deliverable a build target produces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TargetKind {
    #[default]
    Mod,
    Map,
    AssetPack,
}

impl TargetKind {
    pub fn code(self) -> &'static str {
        match self {
            TargetKind::Mod => "mod",
            TargetKind::Map => "map",
            TargetKind::AssetPack => "pack",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "mod" => Some(TargetKind::Mod),
            "map" => Some(TargetKind::Map),
            "pack" | "assetpack" | "asset_pack" => Some(TargetKind::AssetPack),
            _ => None,
        }
    }
}

impl fmt::Display for TargetKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// One buildable zone/package target declared in `atlas-project.ini`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildTarget {
    /// Output zone/target name (e.g. `mod`, `mp_custom`).
    pub name: String,
    pub kind: TargetKind,
    /// Manifest path relative to the workspace root (e.g. `zone_source/mp_custom.zone`).
    pub manifest: PathBuf,
    /// Optional `.map` source path relative to the workspace root (for `Map` targets).
    pub map: Option<PathBuf>,
    /// Optional stock zone filename to derive/patch from (e.g. `mp_nuketown.ff`).
    pub base_zone: Option<String>,
    /// Whether to pack `raw/` overrides into an accompanying `.iwd`.
    pub pack_iwd: bool,
}

/// Porting and deduplication configuration for the project.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemapConfig {
    /// Optional path (relative to workspace root) to a declarative material/techset remap table.
    pub techset_table: Option<PathBuf>,
    /// Stock zones assumed loaded at runtime (defaults to [`TargetGame::default_base_zones`]).
    pub base_zones: Vec<String>,
}

/// Serialized project manifest (`atlas-project.ini`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub schema: u32,
    pub name: String,
    pub target: TargetGame,
    /// Read-only path to the owned target game installation.
    pub base_game: Option<PathBuf>,
    /// Optional staging/drop-in directory (e.g. an `r1xo` mod or zone drop-in folder).
    pub stage_dir: Option<PathBuf>,
    pub paths: ProjectPaths,
    pub sources: Vec<SourceInstall>,
    pub targets: Vec<BuildTarget>,
    pub remap: RemapConfig,
}

impl Project {
    pub fn new(name: impl Into<String>, target: TargetGame) -> Self {
        Self {
            schema: SCHEMA_VERSION,
            name: name.into(),
            target,
            base_game: None,
            stage_dir: None,
            paths: ProjectPaths::default(),
            sources: Vec::new(),
            targets: Vec::new(),
            remap: RemapConfig {
                techset_table: None,
                base_zones: target.default_base_zones().iter().map(|s| (*s).to_string()).collect(),
            },
        }
    }

    /// Parses an `atlas-project.ini` string into a [`Project`].
    pub fn parse(text: &str) -> Result<Self> {
        let ini = Ini::parse(text);
        let name = ini
            .get("project", "name")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .context("missing [project] name")?
            .to_string();
        let schema = match ini.get("project", "schema") {
            Some(s) => s.parse::<u32>().with_context(|| format!("invalid [project] schema: {s}"))?,
            None => SCHEMA_VERSION,
        };
        let target = match ini.get("project", "target") {
            Some(s) => TargetGame::from_code(s).with_context(|| format!("unknown [project] target: {s}"))?,
            None => TargetGame::default(),
        };
        let base_game = non_empty_path(ini.get("project", "base_game"));
        let stage_dir = non_empty_path(ini.get("project", "stage_dir"));

        let mut paths = ProjectPaths::default();
        if let Some(p) = non_empty_path(ini.get("paths", "maps")) {
            paths.maps = p;
        }
        if let Some(p) = non_empty_path(ini.get("paths", "zone_source")) {
            paths.zone_source = p;
        }
        if let Some(p) = non_empty_path(ini.get("paths", "raw")) {
            paths.raw = p;
        }
        if let Some(p) = non_empty_path(ini.get("paths", "ported")) {
            paths.ported = p;
        }
        if let Some(p) = non_empty_path(ini.get("paths", "build")) {
            paths.build = p;
        }

        let mut sources = Vec::new();
        for section in ini.sections_with_prefix("source:") {
            let id = section.trim_start_matches("source:").trim();
            if id.is_empty() {
                continue;
            }
            let game = ini.get(section, "game").unwrap_or("unknown").trim().to_string();
            let path = non_empty_path(ini.get(section, "path")).unwrap_or_default();
            let enabled = ini.get(section, "enabled").map(parse_bool).unwrap_or(true);
            if enabled && path.as_os_str().is_empty() {
                bail!("missing path in enabled [{section}]");
            }
            sources.push(SourceInstall { id: id.to_string(), game, path, enabled });
        }

        let mut targets = Vec::new();
        for section in ini.sections_with_prefix("target:") {
            let tname = section.trim_start_matches("target:").trim();
            if tname.is_empty() {
                continue;
            }
            let kind = match ini.get(section, "kind") {
                Some(k) => TargetKind::from_code(k).with_context(|| format!("unknown kind '{k}' in [{section}]"))?,
                None => TargetKind::Mod,
            };
            let manifest = non_empty_path(ini.get(section, "manifest"))
                .unwrap_or_else(|| paths.zone_source.join(format!("{tname}.zone")));
            let map = non_empty_path(ini.get(section, "map"));
            let base_zone = ini.get(section, "base_zone").map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            let pack_iwd = ini.get(section, "pack_iwd").map(parse_bool).unwrap_or(false);
            targets.push(BuildTarget { name: tname.to_string(), kind, manifest, map, base_zone, pack_iwd });
        }

        let techset_table = non_empty_path(ini.get("remap", "techset_table"));
        let base_zones_raw = ini.get_all("remap", "base_zone");
        let base_zones = if base_zones_raw.is_empty() {
            target.default_base_zones().iter().map(|s| (*s).to_string()).collect()
        } else {
            base_zones_raw.into_iter().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect()
        };

        Ok(Self {
            schema,
            name,
            target,
            base_game,
            stage_dir,
            paths,
            sources,
            targets,
            remap: RemapConfig { techset_table, base_zones },
        })
    }

    /// Serializes the [`Project`] to canonical `atlas-project.ini` text.
    pub fn to_ini_string(&self) -> String {
        let mut ini = Ini::default();
        ini.set("project", "schema", self.schema.to_string());
        ini.set("project", "name", self.name.clone());
        ini.set("project", "target", self.target.code().to_string());
        if let Some(base) = &self.base_game {
            ini.set("project", "base_game", portable_path(base));
        }
        if let Some(stage) = &self.stage_dir {
            ini.set("project", "stage_dir", portable_path(stage));
        }

        ini.set("paths", "maps", portable_path(&self.paths.maps));
        ini.set("paths", "zone_source", portable_path(&self.paths.zone_source));
        ini.set("paths", "raw", portable_path(&self.paths.raw));
        ini.set("paths", "ported", portable_path(&self.paths.ported));
        ini.set("paths", "build", portable_path(&self.paths.build));

        if let Some(table) = &self.remap.techset_table {
            ini.set("remap", "techset_table", portable_path(table));
        }
        for z in &self.remap.base_zones {
            ini.append("remap", "base_zone", z.clone());
        }

        for src in &self.sources {
            let section = format!("source:{}", src.id);
            ini.set(&section, "game", src.game.clone());
            if !src.path.as_os_str().is_empty() {
                ini.set(&section, "path", portable_path(&src.path));
            }
            ini.set(&section, "enabled", if src.enabled { "true" } else { "false" }.to_string());
        }

        for tgt in &self.targets {
            let section = format!("target:{}", tgt.name);
            ini.set(&section, "kind", tgt.kind.code().to_string());
            ini.set(&section, "manifest", portable_path(&tgt.manifest));
            if let Some(map) = &tgt.map {
                ini.set(&section, "map", portable_path(map));
            }
            if let Some(bz) = &tgt.base_zone {
                ini.set(&section, "base_zone", bz.clone());
            }
            ini.set(&section, "pack_iwd", if tgt.pack_iwd { "true" } else { "false" }.to_string());
        }

        ini.to_string()
    }
}

/// Severity level for workspace validation diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Ok,
    Warn,
    Error,
}

impl Severity {
    pub fn tag(self) -> &'static str {
        match self {
            Severity::Ok => "OK",
            Severity::Warn => "WARN",
            Severity::Error => "ERR",
        }
    }
}

/// A single diagnostic produced by [`Workspace::validate`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub severity: Severity,
    pub area: String,
    pub message: String,
}

/// Full validation result for a [`Workspace`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ValidationReport {
    pub checks: Vec<Check>,
}

impl ValidationReport {
    pub fn errors(&self) -> usize {
        self.checks.iter().filter(|c| c.severity == Severity::Error).count()
    }

    pub fn warnings(&self) -> usize {
        self.checks.iter().filter(|c| c.severity == Severity::Warn).count()
    }

    pub fn is_ok(&self) -> bool {
        self.errors() == 0
    }

    fn push(&mut self, severity: Severity, area: impl Into<String>, message: impl Into<String>) {
        self.checks.push(Check { severity, area: area.into(), message: message.into() });
    }
}

/// An opened Atlas project bound to a workspace root directory on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace {
    pub root: PathBuf,
    pub project: Project,
}

impl Workspace {
    /// Initializes a new project workspace at `root`, creating standard folders,
    /// `atlas-project.ini`, a starter `.gitignore`, and a starter `mod` zone manifest.
    pub fn init(
        root: impl Into<PathBuf>,
        name: impl Into<String>,
        target: TargetGame,
        base_game: Option<PathBuf>,
        stage_dir: Option<PathBuf>,
    ) -> Result<Self> {
        let root = root.into();
        let manifest = root.join(PROJECT_FILE);
        if manifest.exists() {
            bail!("project already exists at {}", manifest.display());
        }

        let name = name.into();
        validate_identifier(&name, "project name")?;

        let mut project = Project::new(name, target);
        project.base_game = base_game;
        project.stage_dir = stage_dir;

        let default_manifest = project.paths.zone_source.join("mod.zone");
        project.targets.push(BuildTarget {
            name: "mod".to_string(),
            kind: TargetKind::Mod,
            manifest: default_manifest,
            map: None,
            base_zone: None,
            pack_iwd: false,
        });

        let ws = Self { root, project };
        ws.ensure_dirs()?;
        ws.save()?;
        ws.write_default_files()?;
        Ok(ws)
    }

    /// Opens an existing workspace from either its root directory or its `atlas-project.ini` path.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let (root, manifest) = if path.is_file() {
            let parent = path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
            (parent, path.to_path_buf())
        } else {
            (path.to_path_buf(), path.join(PROJECT_FILE))
        };
        let text = std::fs::read_to_string(&manifest)
            .with_context(|| format!("reading {}", manifest.display()))?;
        let project = Project::parse(&text)
            .with_context(|| format!("parsing {}", manifest.display()))?;
        Ok(Self { root, project })
    }

    /// Walks upward from `start` to find the nearest directory containing `atlas-project.ini`.
    pub fn discover(start: impl AsRef<Path>) -> Option<PathBuf> {
        let mut cur = if start.as_ref().is_file() {
            start.as_ref().parent()?.to_path_buf()
        } else {
            start.as_ref().to_path_buf()
        };
        loop {
            if cur.join(PROJECT_FILE).is_file() {
                return Some(cur);
            }
            if !cur.pop() {
                return None;
            }
        }
    }

    /// Saves `atlas-project.ini` to disk.
    pub fn save(&self) -> Result<()> {
        let manifest = self.manifest_path();
        if let Some(parent) = manifest.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        std::fs::write(&manifest, self.project.to_ini_string())
            .with_context(|| format!("writing {}", manifest.display()))
    }

    /// Creates all configured workspace subdirectories if they do not exist.
    pub fn ensure_dirs(&self) -> Result<()> {
        std::fs::create_dir_all(&self.root)
            .with_context(|| format!("creating {}", self.root.display()))?;
        for (_, rel) in self.project.paths.all_dirs() {
            let dir = self.resolve(rel);
            std::fs::create_dir_all(&dir)
                .with_context(|| format!("creating {}", dir.display()))?;
        }
        Ok(())
    }

    fn write_default_files(&self) -> Result<()> {
        let gitignore = self.root.join(".gitignore");
        if !gitignore.exists() {
            let content = "# Atlas build outputs and local caches (never commit retail/derived binaries)\nbuild/\n*.ff\n*.iwd\n*.ifs\n.atlas-cache/\n";
            std::fs::write(&gitignore, content)
                .with_context(|| format!("writing {}", gitignore.display()))?;
        }
        for tgt in &self.project.targets {
            self.ensure_target_manifest(tgt)?;
        }
        Ok(())
    }

    fn ensure_target_manifest(&self, tgt: &BuildTarget) -> Result<()> {
        let path = self.resolve(&tgt.manifest);
        if path.exists() {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let header = format!(
            "// Atlas zone manifest for target '{}' ({})\n>game,{}\n",
            tgt.name,
            tgt.kind,
            self.project.target.code(),
        );
        std::fs::write(&path, header).with_context(|| format!("writing {}", path.display()))
    }

    pub fn manifest_path(&self) -> PathBuf {
        self.root.join(PROJECT_FILE)
    }

    pub fn maps_dir(&self) -> PathBuf {
        self.resolve(&self.project.paths.maps)
    }

    pub fn zone_source_dir(&self) -> PathBuf {
        self.resolve(&self.project.paths.zone_source)
    }

    pub fn raw_dir(&self) -> PathBuf {
        self.resolve(&self.project.paths.raw)
    }

    pub fn ported_dir(&self) -> PathBuf {
        self.resolve(&self.project.paths.ported)
    }

    pub fn build_dir(&self) -> PathBuf {
        self.resolve(&self.project.paths.build)
    }

    /// Resolves a workspace-relative path against `self.root` (absolute paths are returned unchanged).
    pub fn resolve(&self, path: &Path) -> PathBuf {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.root.join(path)
        }
    }

    /// Adds or replaces a porting source install by `id`.
    pub fn add_source(&mut self, source: SourceInstall) -> Result<()> {
        validate_identifier(&source.id, "source id")?;
        if let Some(existing) = self.project.sources.iter_mut().find(|s| s.id.eq_ignore_ascii_case(&source.id)) {
            *existing = source;
        } else {
            self.project.sources.push(source);
        }
        Ok(())
    }

    pub fn remove_source(&mut self, id: &str) -> bool {
        let before = self.project.sources.len();
        self.project.sources.retain(|s| !s.id.eq_ignore_ascii_case(id));
        self.project.sources.len() != before
    }

    /// Adds or replaces a build target by `name`, and creates a starter manifest file if missing.
    pub fn add_target(&mut self, target: BuildTarget) -> Result<()> {
        validate_identifier(&target.name, "target name")?;
        self.ensure_target_manifest(&target)?;
        if let Some(existing) = self.project.targets.iter_mut().find(|t| t.name.eq_ignore_ascii_case(&target.name)) {
            *existing = target;
        } else {
            self.project.targets.push(target);
        }
        Ok(())
    }

    pub fn remove_target(&mut self, name: &str) -> bool {
        let before = self.project.targets.len();
        self.project.targets.retain(|t| !t.name.eq_ignore_ascii_case(name));
        self.project.targets.len() != before
    }

    /// Validates workspace structure, configured installs, build targets, and remap config.
    pub fn validate(&self) -> ValidationReport {
        let mut report = ValidationReport::default();

        if self.project.schema > SCHEMA_VERSION {
            report.push(
                Severity::Error,
                "schema",
                format!("manifest schema v{} is newer than supported v{SCHEMA_VERSION}", self.project.schema),
            );
        } else {
            report.push(
                Severity::Ok,
                "schema",
                format!("schema v{}, target {}", self.project.schema, self.project.target.display_name()),
            );
        }

        match crate::zone::backend::backend_for(self.project.target) {
            Some(backend) => {
                report.push(
                    Severity::Ok,
                    "backend",
                    format!("{} capabilities: {}", backend.target().code(), backend.capabilities().describe()),
                );
            }
            None => {
                report.push(
                    Severity::Warn,
                    "backend",
                    format!("no TargetBackend writer/validator yet for {} (Phase 5)", self.project.target.code()),
                );
            }
        }

        for (label, rel) in self.project.paths.all_dirs() {
            let dir = self.resolve(rel);
            if dir.is_dir() {
                report.push(Severity::Ok, format!("dir:{label}"), format!("{}", dir.display()));
            } else {
                report.push(
                    Severity::Warn,
                    format!("dir:{label}"),
                    format!("missing directory {}", dir.display()),
                );
            }
        }

        match &self.project.base_game {
            Some(path) if path.is_dir() => {
                report.push(Severity::Ok, "base_game", format!("read-only install at {}", path.display()));
            }
            Some(path) => {
                report.push(
                    Severity::Error,
                    "base_game",
                    format!("configured base_game does not exist: {}", path.display()),
                );
            }
            None => {
                report.push(
                    Severity::Warn,
                    "base_game",
                    "base_game not set (required to resolve stock zones, keys, and assets)",
                );
            }
        }

        if let (Some(stage), Some(base)) = (&self.project.stage_dir, &self.project.base_game)
            && same_path(stage, base)
        {
            report.push(
                Severity::Error,
                "stage_dir",
                "stage_dir must not be the same folder as read-only base_game",
            );
        }

        let mut seen_sources = BTreeSet::new();
        for src in &self.project.sources {
            let key = src.id.to_ascii_lowercase();
            if !seen_sources.insert(key) {
                report.push(Severity::Error, format!("source:{}", src.id), "duplicate source id");
            }
            if !src.enabled {
                report.push(Severity::Ok, format!("source:{}", src.id), "disabled");
            } else if src.path.is_dir() {
                report.push(
                    Severity::Ok,
                    format!("source:{}", src.id),
                    format!("{} ({})", src.path.display(), src.game),
                );
            } else {
                report.push(
                    Severity::Error,
                    format!("source:{}", src.id),
                    format!("source path does not exist: {}", src.path.display()),
                );
            }
        }

        if self.project.targets.is_empty() {
            report.push(Severity::Warn, "targets", "no build targets declared");
        }
        let mut seen_targets = BTreeSet::new();
        for tgt in &self.project.targets {
            let key = tgt.name.to_ascii_lowercase();
            if !seen_targets.insert(key) {
                report.push(Severity::Error, format!("target:{}", tgt.name), "duplicate target name");
            }
            let mpath = self.resolve(&tgt.manifest);
            if mpath.is_file() {
                report.push(
                    Severity::Ok,
                    format!("target:{}", tgt.name),
                    format!("{} -> {}", tgt.kind, mpath.display()),
                );
            } else {
                report.push(
                    Severity::Error,
                    format!("target:{}", tgt.name),
                    format!("missing zone manifest {}", mpath.display()),
                );
            }
            if let Some(map) = &tgt.map {
                let map_path = self.resolve(map);
                if !map_path.is_file() {
                    report.push(
                        Severity::Warn,
                        format!("target:{}", tgt.name),
                        format!("map source not found yet: {}", map_path.display()),
                    );
                }
            }
        }

        if let Some(table) = &self.project.remap.techset_table {
            let p = self.resolve(table);
            if p.is_file() {
                report.push(Severity::Ok, "remap", format!("techset table {}", p.display()));
            } else {
                report.push(
                    Severity::Error,
                    "remap",
                    format!("configured techset_table not found: {}", p.display()),
                );
            }
        }

        report
    }

    /// Exports this workspace as an unencrypted, Deflate-compressed `.atlasproj` archive.
    /// Automatically excludes `build/`, retail/derived binaries (`*.ff`, `*.iwd`, `*.ifs`), and caches.
    pub fn export_archive(&self, out_path: &Path, opts: ExportOptions) -> Result<ExportReport> {
        use std::io::Write;
        use zip::write::SimpleFileOptions;
        use zip::{CompressionMethod, ZipWriter};

        let mut exported = self.project.clone();
        if !opts.include_local_paths {
            exported.base_game = None;
            exported.stage_dir = None;
            for src in &mut exported.sources {
                src.path = PathBuf::new();
                src.enabled = false;
            }
        }

        let mut files_to_pack: Vec<(String, PathBuf)> = Vec::new();
        let mut skipped = 0usize;

        for root_file in [".gitignore", "README.md"] {
            let p = self.root.join(root_file);
            if p.is_file() {
                files_to_pack.push((root_file.to_string(), p));
            }
        }

        for (label, rel) in self.project.paths.all_dirs() {
            if label == "build" {
                continue;
            }
            let dir = self.resolve(rel);
            if !dir.is_dir() {
                continue;
            }
            let rel_prefix = portable_path(rel);
            collect_export_files(&dir, &rel_prefix, &mut files_to_pack, &mut skipped)?;
        }
        files_to_pack.sort_by(|a, b| a.0.cmp(&b.0));

        if let Some(parent) = out_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let tmp = out_path.with_extension(format!("{PROJECT_ARCHIVE_EXT}.tmp"));
        let res = (|| -> Result<ExportReport> {
            let file = std::fs::File::create(&tmp)
                .with_context(|| format!("creating {}", tmp.display()))?;
            let mut zw = ZipWriter::new(file);
            let zopts = SimpleFileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .compression_level(Some(6));

            let manifest_bytes = exported.to_ini_string().into_bytes();
            let mut bytes_raw = manifest_bytes.len() as u64;
            zw.start_file(PROJECT_FILE, zopts)?;
            zw.write_all(&manifest_bytes)?;

            for (arc_name, src_path) in &files_to_pack {
                let data = std::fs::read(src_path)
                    .with_context(|| format!("reading {}", src_path.display()))?;
                bytes_raw += data.len() as u64;
                zw.start_file(arc_name, zopts)?;
                zw.write_all(&data)?;
            }

            let file = zw.finish()?;
            drop(file);
            let bytes_compressed = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
            Ok(ExportReport {
                files: files_to_pack.len() + 1,
                bytes_raw,
                bytes_compressed,
                skipped,
            })
        })();

        match res {
            Ok(report) => {
                std::fs::rename(&tmp, out_path)
                    .with_context(|| format!("finalizing {}", out_path.display()))?;
                Ok(report)
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(e)
            }
        }
    }

    /// Imports an unencrypted `.atlasproj` archive into `dest_dir` with path-traversal protection.
    pub fn import_archive(archive_path: &Path, dest_dir: &Path, force: bool) -> Result<Workspace> {
        if dest_dir.exists() && !force {
            let has_entries = std::fs::read_dir(dest_dir)
                .with_context(|| format!("reading {}", dest_dir.display()))?
                .next()
                .is_some();
            if has_entries {
                bail!(
                    "destination directory is not empty: {} (pass --force to overwrite)",
                    dest_dir.display()
                );
            }
        }

        let file = std::fs::File::open(archive_path)
            .with_context(|| format!("opening {}", archive_path.display()))?;
        let mut za = zip::ZipArchive::new(file)
            .with_context(|| format!("reading archive {}", archive_path.display()))?;

        // Validate every entry before writing anything to disk.
        let mut has_manifest = false;
        for i in 0..za.len() {
            let entry = za.by_index_raw(i)?;
            let name = entry.name()?.replace('\\', "/");
            if is_unsafe_archive_path(&name) {
                bail!("unsafe path in project archive: '{name}'");
            }
            if name == PROJECT_FILE {
                has_manifest = true;
            }
        }
        if !has_manifest {
            bail!("archive does not contain {PROJECT_FILE}");
        }

        std::fs::create_dir_all(dest_dir)
            .with_context(|| format!("creating {}", dest_dir.display()))?;
        for i in 0..za.len() {
            let mut entry = za.by_index(i)?;
            let name = entry.name()?.replace('\\', "/");
            if entry.is_dir() || name.ends_with('/') {
                let dir = dest_dir.join(name.trim_end_matches('/'));
                std::fs::create_dir_all(&dir)?;
                continue;
            }
            let out_file = dest_dir.join(&name);
            if let Some(parent) = out_file.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut dst = std::fs::File::create(&out_file)
                .with_context(|| format!("writing {}", out_file.display()))?;
            std::io::copy(&mut entry, &mut dst)
                .with_context(|| format!("extracting {name}"))?;
        }

        let ws = Workspace::open(dest_dir)?;
        ws.ensure_dirs()?;
        Ok(ws)
    }
}

/// Options for [`Workspace::export_archive`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExportOptions {
    /// Keep machine-specific `base_game`, `stage_dir`, and source install paths.
    /// Defaults to `false` so exported archives are portable and safe to share.
    pub include_local_paths: bool,
}

/// Summary returned by [`Workspace::export_archive`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExportReport {
    pub files: usize,
    pub bytes_raw: u64,
    pub bytes_compressed: u64,
    pub skipped: usize,
}

fn is_excluded_from_export(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    matches!(ext.as_deref(), Some("ff" | "iwd" | "ifs"))
}

fn collect_export_files(
    dir: &Path,
    prefix: &str,
    out: &mut Vec<(String, PathBuf)>,
    skipped: &mut usize,
) -> Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".atlas-cache" {
            continue;
        }
        let path = entry.path();
        let arc_name = format!("{prefix}/{name}");
        if path.is_dir() {
            collect_export_files(&path, &arc_name, out, skipped)?;
        } else if path.is_file() {
            if is_excluded_from_export(&path) {
                *skipped += 1;
            } else {
                out.push((arc_name, path));
            }
        }
    }
    Ok(())
}

fn is_unsafe_archive_path(name: &str) -> bool {
    if name.is_empty() || name.starts_with('/') || name.contains(':') {
        return true;
    }
    name.split('/').any(|part| part == "..")
}

fn non_empty_path(val: Option<&str>) -> Option<PathBuf> {
    val.map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from)
}

fn parse_bool(s: &str) -> bool {
    matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

fn portable_path(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => portable_path(a).eq_ignore_ascii_case(&portable_path(b)),
    }
}

fn validate_identifier(s: &str, label: &str) -> Result<()> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        bail!("{label} cannot be empty");
    }
    if trimmed.contains(['[', ']', '\n', '\r', '=']) {
        bail!("{label} contains invalid characters: '{trimmed}'");
    }
    Ok(())
}

/// CLI entrypoint for `atlas --project <subcommand> ...`.
pub fn run_cli(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("init") => cli_init(&args[1..]),
        Some("info") => cli_info(&args[1..]),
        Some("check") => cli_check(&args[1..]),
        Some("check-closure") => cli_check_closure(&args[1..]),
        Some("add-source") => cli_add_source(&args[1..]),
        Some("add-target") => cli_add_target(&args[1..]),
        Some("build") => cli_build(&args[1..]),
        Some("lint-gsc") => cli_lint_gsc(&args[1..]),
        Some("export") => cli_export(&args[1..]),
        Some("import") => cli_import(&args[1..]),
        _ => bail!(
            "usage:\n  \
             atlas --project init DIR [--name NAME] [--target codol-3.19|codol-qa|iw3|iw4|iw5|t6] [--base-game PATH] [--stage-dir PATH]\n  \
             atlas --project info [DIR]\n  \
             atlas --project check [DIR]\n  \
             atlas --project check-closure [DIR] [TARGET]\n  \
             atlas --project lint-gsc [DIR]\n  \
             atlas --project add-source [DIR] ID GAME PATH\n  \
             atlas --project add-target [DIR] NAME [--kind mod|map|pack] [--manifest PATH] [--map PATH] [--base-zone ZONE] [--iwd]\n  \
             atlas --project build [DIR] [TARGET|--all] [--stage] [--dry-run]\n  \
             atlas --project export [DIR] OUT.atlasproj [--include-paths]\n  \
             atlas --project import IN.atlasproj DEST_DIR [--force]"
        ),
    }
}

fn cli_check_closure(args: &[String]) -> Result<()> {
    let mut dir: Option<&str> = None;
    let mut target: Option<&str> = None;
    for a in args {
        if a.starts_with('-') {
            bail!("unknown option for --project check-closure: {a}");
        }
        if dir.is_none() && Path::new(a).join(PROJECT_FILE).is_file() {
            dir = Some(a);
        } else if target.is_none() {
            target = Some(a);
        } else {
            bail!("unexpected argument for --project check-closure: {a}");
        }
    }
    let ws = open_or_discover(dir)?;
    let report = crate::zone::linker::check_closure(&ws, target)?;
    println!("{}", report.summary());
    if !report.validation.is_ok() {
        bail!(
            "closure check failed with {} error(s)",
            report.validation.errors()
        );
    }
    Ok(())
}

fn cli_lint_gsc(args: &[String]) -> Result<()> {
    let ws = open_or_discover(args.first().map(String::as_str))?;
    let raw_dir = ws.resolve(&ws.project.paths.raw);
    let dialect = crate::gsc::GscDialect::from_target(ws.project.target);
    let mut reports = crate::gsc::lint_directory(&raw_dir, dialect);
    let search_roots = vec![raw_dir.clone()];
    let mut total_errors = 0usize;
    let mut total_warnings = 0usize;
    for r in &mut reports {
        crate::gsc::validate_includes(r, &search_roots);
        total_errors += r.errors();
        total_warnings += r.warnings();
        for d in &r.diagnostics {
            eprintln!("[{}] {}:{}:{}: {}", d.severity.tag(), d.file.display(), d.line, d.col, d.message);
        }
    }
    println!(
        "GSC lint ({}): {} file(s), {} error(s), {} warning(s)",
        dialect.code(),
        reports.len(),
        total_errors,
        total_warnings
    );
    if total_errors > 0 {
        bail!("GSC lint failed with {total_errors} error(s)");
    }
    Ok(())
}

fn open_or_discover(dir: Option<&str>) -> Result<Workspace> {
    if let Some(d) = dir {
        return Workspace::open(d);
    }
    let cwd = std::env::current_dir().context("reading current directory")?;
    let root = Workspace::discover(&cwd)
        .with_context(|| format!("no {PROJECT_FILE} found in {} or any parent directory", cwd.display()))?;
    Workspace::open(root)
}

fn cli_init(args: &[String]) -> Result<()> {
    let dir = args.first().filter(|a| !a.starts_with('-')).context("missing project directory")?;
    let root = PathBuf::from(dir);
    let mut name: Option<String> = None;
    let mut target = TargetGame::default();
    let mut base_game: Option<PathBuf> = None;
    let mut stage_dir: Option<PathBuf> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--name" => {
                name = Some(args.get(i + 1).context("--name requires a value")?.clone());
                i += 2;
            }
            "--target" => {
                let raw = args.get(i + 1).context("--target requires a value")?;
                target = TargetGame::from_code(raw).with_context(|| format!("unknown target '{raw}'"))?;
                i += 2;
            }
            "--base-game" => {
                base_game = Some(PathBuf::from(args.get(i + 1).context("--base-game requires a path")?));
                i += 2;
            }
            "--stage-dir" => {
                stage_dir = Some(PathBuf::from(args.get(i + 1).context("--stage-dir requires a path")?));
                i += 2;
            }
            other => bail!("unknown option for --project init: {other}"),
        }
    }

    let project_name = name.unwrap_or_else(|| {
        root.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "atlas_project".to_string())
    });

    let ws = Workspace::init(&root, project_name, target, base_game, stage_dir)?;
    println!("initialized {} ({}) at {}", ws.project.name, ws.project.target.display_name(), ws.root.display());
    println!("manifest: {}", ws.manifest_path().display());
    Ok(())
}

fn cli_info(args: &[String]) -> Result<()> {
    let ws = open_or_discover(args.first().map(String::as_str))?;
    println!("project:    {} (schema v{})", ws.project.name, ws.project.schema);
    println!("root:       {}", ws.root.display());
    println!("target:     {} ({})", ws.project.target.display_name(), ws.project.target.code());
    println!(
        "base_game:  {}",
        ws.project.base_game.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "(not set)".into())
    );
    if let Some(stage) = &ws.project.stage_dir {
        println!("stage_dir:  {}", stage.display());
    }
    println!("base_zones: {}", ws.project.remap.base_zones.join(", "));
    println!("sources ({}):", ws.project.sources.len());
    for s in &ws.project.sources {
        let state = if s.enabled { "enabled" } else { "disabled" };
        println!("  - {} [{}] {} ({state})", s.id, s.game, s.path.display());
    }
    println!("targets ({}):", ws.project.targets.len());
    for t in &ws.project.targets {
        let mut extra = Vec::new();
        if let Some(m) = &t.map {
            extra.push(format!("map={}", m.display()));
        }
        if let Some(bz) = &t.base_zone {
            extra.push(format!("base_zone={bz}"));
        }
        if t.pack_iwd {
            extra.push("iwd".into());
        }
        let suffix = if extra.is_empty() { String::new() } else { format!(" [{}]", extra.join(", ")) };
        println!("  - {} ({}) -> {}{suffix}", t.name, t.kind, t.manifest.display());
    }
    Ok(())
}

fn cli_check(args: &[String]) -> Result<()> {
    let ws = open_or_discover(args.first().map(String::as_str))?;
    let report = ws.validate();
    for c in &report.checks {
        println!("[{:>4}] {:<18} {}", c.severity.tag(), c.area, c.message);
    }
    println!(
        "summary: {} check(s), {} warning(s), {} error(s)",
        report.checks.len(),
        report.warnings(),
        report.errors()
    );
    if !report.is_ok() {
        bail!("project validation failed with {} error(s)", report.errors());
    }
    Ok(())
}

fn cli_add_source(args: &[String]) -> Result<()> {
    let (dir, rest) = match args.len() {
        3 => (None, args),
        4 => (Some(args[0].as_str()), &args[1..]),
        _ => bail!("usage: atlas --project add-source [DIR] ID GAME PATH"),
    };
    let mut ws = open_or_discover(dir)?;
    ws.add_source(SourceInstall {
        id: rest[0].clone(),
        game: rest[1].clone(),
        path: PathBuf::from(&rest[2]),
        enabled: true,
    })?;
    ws.save()?;
    println!("saved source '{}' ({}) -> {}", rest[0], rest[1], rest[2]);
    Ok(())
}

fn cli_add_target(args: &[String]) -> Result<()> {
    if args.is_empty() {
        bail!("usage: atlas --project add-target [DIR] NAME [--kind mod|map|pack] [--manifest PATH] [--map PATH] [--base-zone ZONE] [--iwd]");
    }
    let (dir, name, flag_start) = if args.len() >= 2 && !args[1].starts_with('-') && Path::new(&args[0]).join(PROJECT_FILE).is_file() {
        (Some(args[0].as_str()), args[1].clone(), 2)
    } else {
        (None, args[0].clone(), 1)
    };
    let mut ws = open_or_discover(dir)?;
    let mut kind = TargetKind::Mod;
    let mut manifest: Option<PathBuf> = None;
    let mut map: Option<PathBuf> = None;
    let mut base_zone: Option<String> = None;
    let mut pack_iwd = false;

    let mut i = flag_start;
    while i < args.len() {
        match args[i].as_str() {
            "--kind" => {
                let raw = args.get(i + 1).context("--kind requires a value")?;
                kind = TargetKind::from_code(raw).with_context(|| format!("unknown kind '{raw}'"))?;
                i += 2;
            }
            "--manifest" => {
                manifest = Some(PathBuf::from(args.get(i + 1).context("--manifest requires a path")?));
                i += 2;
            }
            "--map" => {
                map = Some(PathBuf::from(args.get(i + 1).context("--map requires a path")?));
                i += 2;
            }
            "--base-zone" => {
                base_zone = Some(args.get(i + 1).context("--base-zone requires a zone name")?.clone());
                i += 2;
            }
            "--iwd" => {
                pack_iwd = true;
                i += 1;
            }
            other => bail!("unknown option for --project add-target: {other}"),
        }
    }

    let manifest = manifest.unwrap_or_else(|| ws.project.paths.zone_source.join(format!("{name}.zone")));
    let tgt = BuildTarget { name: name.clone(), kind, manifest: manifest.clone(), map, base_zone, pack_iwd };
    ws.add_target(tgt)?;
    ws.save()?;
    println!("saved target '{name}' ({kind}) -> {}", manifest.display());
    Ok(())
}

fn cli_build(args: &[String]) -> Result<()> {
    let mut dir: Option<&str> = None;
    let mut target: Option<&str> = None;
    let mut all = false;
    let mut opts = crate::zone::linker::BuildOptions::default();

    for a in args {
        match a.as_str() {
            "--stage" => opts.stage = true,
            "--dry-run" => opts.dry_run = true,
            "--all" => all = true,
            other if other.starts_with('-') => bail!("unknown option for --project build: {other}"),
            other => {
                if dir.is_none() && Path::new(other).join(PROJECT_FILE).is_file() {
                    dir = Some(other);
                } else if target.is_none() {
                    target = Some(other);
                } else {
                    bail!("unexpected argument for --project build: {other}");
                }
            }
        }
    }

    let ws = open_or_discover(dir)?;
    let reports = if all {
        crate::zone::linker::build_all(&ws, opts)?
    } else {
        vec![crate::zone::linker::build_target(&ws, target, opts)?]
    };

    for r in reports {
        println!("{}", r.summary());
    }
    Ok(())
}

fn cli_export(args: &[String]) -> Result<()> {
    let mut include_local_paths = false;
    let mut pos: Vec<&str> = Vec::new();
    for a in args {
        match a.as_str() {
            "--include-paths" => include_local_paths = true,
            other if other.starts_with('-') => bail!("unknown option for --project export: {other}"),
            other => pos.push(other),
        }
    }
    let (dir, out) = match pos.as_slice() {
        [out] => (None, PathBuf::from(out)),
        [dir, out] => (Some(*dir), PathBuf::from(out)),
        _ => bail!("usage: atlas --project export [DIR] OUT.atlasproj [--include-paths]"),
    };
    let ws = open_or_discover(dir)?;
    let report = ws.export_archive(&out, ExportOptions { include_local_paths })?;
    println!(
        "exported {} file(s) ({} -> {} bytes, {} skipped) -> {}",
        report.files,
        report.bytes_raw,
        report.bytes_compressed,
        report.skipped,
        out.display()
    );
    Ok(())
}

fn cli_import(args: &[String]) -> Result<()> {
    let mut force = false;
    let mut pos: Vec<&str> = Vec::new();
    for a in args {
        match a.as_str() {
            "--force" => force = true,
            other if other.starts_with('-') => bail!("unknown option for --project import: {other}"),
            other => pos.push(other),
        }
    }
    let [archive, dest] = pos.as_slice() else {
        bail!("usage: atlas --project import IN.atlasproj DEST_DIR [--force]");
    };
    let ws = Workspace::import_archive(Path::new(archive), Path::new(dest), force)?;
    println!(
        "imported '{}' ({}) -> {}",
        ws.project.name,
        ws.project.target.display_name(),
        ws.root.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("atlas_project_test_{tag}_{}_{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn manifest_round_trips_all_sections() {
        let mut p = Project::new("codol_remaster", TargetGame::Codol319);
        p.base_game = Some(PathBuf::from("D:/Games/CODOL_319"));
        p.stage_dir = Some(PathBuf::from("D:/Games/r1xo_stage"));
        p.remap.techset_table = Some(PathBuf::from("ported/techsets.ini"));
        p.sources.push(SourceInstall {
            id: "mw2".into(),
            game: "iw4".into(),
            path: PathBuf::from("D:/Games/MW2"),
            enabled: true,
        });
        p.sources.push(SourceInstall {
            id: "bo2".into(),
            game: "t6".into(),
            path: PathBuf::from("D:/Games/BO2"),
            enabled: false,
        });
        p.targets.push(BuildTarget {
            name: "mp_rust_codol".into(),
            kind: TargetKind::Map,
            manifest: PathBuf::from("zone_source/mp_rust_codol.zone"),
            map: Some(PathBuf::from("maps/mp_rust_codol.map")),
            base_zone: Some("mp_rust.ff".into()),
            pack_iwd: true,
        });

        let text = p.to_ini_string();
        let parsed = Project::parse(&text).unwrap();
        assert_eq!(parsed, p);
    }

    #[test]
    fn workspace_init_open_discover_and_validate() {
        let root = temp_dir("init");
        let fake_game = temp_dir("fake_game");
        std::fs::create_dir_all(&fake_game).unwrap();

        let ws = Workspace::init(&root, "my_codol_sdk", TargetGame::Codol319, Some(fake_game.clone()), None).unwrap();
        assert!(ws.manifest_path().is_file());
        assert!(ws.maps_dir().is_dir());
        assert!(ws.zone_source_dir().is_dir());
        assert!(ws.raw_dir().is_dir());
        assert!(ws.ported_dir().is_dir());
        assert!(ws.build_dir().is_dir());
        assert!(root.join(".gitignore").is_file());
        assert!(root.join("zone_source/mod.zone").is_file());

        // Discover from a nested directory
        let nested = root.join("maps/sub");
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(Workspace::discover(&nested), Some(root.clone()));

        // Re-open from directory and from manifest path
        let reopened = Workspace::open(&root).unwrap();
        assert_eq!(reopened.project, ws.project);
        let reopened_file = Workspace::open(ws.manifest_path()).unwrap();
        assert_eq!(reopened_file.project, ws.project);

        // Clean validation
        let report = reopened.validate();
        assert!(report.is_ok(), "unexpected errors: {:?}", report.checks);
        assert_eq!(report.warnings(), 0);

        // Refuses double init
        assert!(Workspace::init(&root, "dup", TargetGame::Codol319, None, None).is_err());

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&fake_game);
    }

    #[test]
    fn workspace_add_source_target_and_catch_errors() {
        let root = temp_dir("mutate");
        let fake_game = temp_dir("fake_base");
        let fake_mw2 = temp_dir("fake_mw2");
        std::fs::create_dir_all(&fake_game).unwrap();
        std::fs::create_dir_all(&fake_mw2).unwrap();

        let mut ws = Workspace::init(&root, "port_test", TargetGame::CodolQa, Some(fake_game.clone()), Some(fake_game.clone())).unwrap();
        // stage_dir == base_game must fail validation
        assert!(!ws.validate().is_ok());

        ws.project.stage_dir = None;
        ws.add_source(SourceInstall {
            id: "mw2".into(),
            game: "iw4".into(),
            path: fake_mw2.clone(),
            enabled: true,
        })
        .unwrap();
        ws.add_target(BuildTarget {
            name: "mp_arena".into(),
            kind: TargetKind::Map,
            manifest: PathBuf::from("zone_source/mp_arena.zone"),
            map: Some(PathBuf::from("maps/mp_arena.map")),
            base_zone: None,
            pack_iwd: true,
        })
        .unwrap();
        ws.save().unwrap();

        let reloaded = Workspace::open(&root).unwrap();
        assert_eq!(reloaded.project.sources.len(), 1);
        assert_eq!(reloaded.project.targets.len(), 2);
        assert!(root.join("zone_source/mp_arena.zone").is_file());

        // Map file doesn't exist yet -> warning, but 0 errors
        let report = reloaded.validate();
        assert!(report.is_ok(), "unexpected errors: {:?}", report.checks);
        assert_eq!(report.warnings(), 1);

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&fake_game);
        let _ = std::fs::remove_dir_all(&fake_mw2);
    }

    #[test]
    fn project_archive_export_excludes_binaries_and_imports_cleanly() {
        let root = temp_dir("arc_src");
        let dest = temp_dir("arc_dst");
        let base = temp_dir("arc_base");
        std::fs::create_dir_all(&base).unwrap();
        let archive = temp_dir("arc_out").join("demo.atlasproj");

        let mut ws = Workspace::init(&root, "portable_mod", TargetGame::Codol319, Some(base.clone()), None).unwrap();
        ws.add_source(SourceInstall {
            id: "mw2".into(),
            game: "iw4".into(),
            path: base.clone(),
            enabled: true,
        })
        .unwrap();
        ws.save().unwrap();
        std::fs::write(ws.raw_dir().join("script.gsc"), "init() { println(\"hi\"); }\n").unwrap();
        std::fs::write(ws.raw_dir().join("skip.ff"), b"binary").unwrap();
        std::fs::write(ws.build_dir().join("out.iwd"), b"build_output").unwrap();

        let rep = ws.export_archive(&archive, ExportOptions::default()).unwrap();
        assert_eq!(rep.skipped, 1, "skip.ff must be excluded");
        assert!(archive.is_file());

        let imported = Workspace::import_archive(&archive, &dest, false).unwrap();
        assert_eq!(imported.project.name, "portable_mod");
        assert_eq!(imported.project.base_game, None, "local base_game path stripped by default");
        assert_eq!(imported.project.sources.len(), 1);
        assert!(!imported.project.sources[0].enabled, "source kept disabled without local path");
        assert!(imported.raw_dir().join("script.gsc").is_file());
        assert!(!imported.raw_dir().join("skip.ff").exists());
        assert!(!imported.build_dir().join("out.iwd").exists());

        // Non-empty destination refused without force
        assert!(Workspace::import_archive(&archive, &dest, false).is_err());

        // Unsafe path-traversal entry rejected
        let bad_arc = temp_dir("arc_bad").join("evil.atlasproj");
        std::fs::create_dir_all(bad_arc.parent().unwrap()).unwrap();
        {
            use std::io::Write;
            let f = std::fs::File::create(&bad_arc).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file(PROJECT_FILE, opts).unwrap();
            zw.write_all(b"[project]\nname = x\n").unwrap();
            zw.start_file("../escape.txt", opts).unwrap();
            zw.write_all(b"nope").unwrap();
            zw.finish().unwrap();
        }
        assert!(Workspace::import_archive(&bad_arc, &temp_dir("arc_bad_dst"), true).is_err());

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&dest);
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(archive.parent().unwrap());
        let _ = std::fs::remove_dir_all(bad_arc.parent().unwrap());
    }
}
