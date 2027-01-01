//! Manifest-driven zone linker and standalone CoDOL 3.19 (`v461`) `mod.ff` compiler.
//!
//! Supports two modes:
//! 1. **Standalone `mod.ff` compilation** (`base_zone = None`): synthesizes a CoDOL 3.19/QA zone
//!    from scratch via [`super::writer::ZoneBuilder::new_empty`], resolves transitive dependencies
//!    from `raw/`, `ported/`, and configured `sources`, deduplicates against `ignore` stock zones,
//!    emits Tier-1 and Tier-2 v461 assets, verifies 100% through `Replay` + `CodolBackend::validate_zone`,
//!    and seals an unsigned `IWffu100` fastfile.
//! 2. **Stock-zone patching** (`base_zone = Some(...)`): applies `.map` edits onto a stock zone
//!    through [`super::mapwrite`], validates, diffs, and seals.

use super::backend::{self, PreSaveReport, ZoneDiff};
use super::compile::{
    MaterialConstSpec, MaterialSpec, MaterialTexSpec, TYPE_ADDON_MAP_ENTS, TYPE_IMAGE,
    TYPE_LOCALIZE, TYPE_MATERIAL, TYPE_NET_CONST_STRINGS, TYPE_RAWFILE, TYPE_STRINGTABLE,
    TYPE_TECHSET, compile_addon_map_ents_319, compile_image_from_dds, compile_image_from_iwi,
    compile_image_from_png, compile_image_placeholder, compile_localize, compile_material,
    compile_net_const_strings, compile_rawfile, compile_string_table, compile_techset_ref,
    parse_csv, parse_str_file,
};
use super::compile_tier2::{
    AnimSpec, AttachmentSpec, AttachmentValue, FxElemSpec, FxSpec, LoadedSoundSpec, ModelSpec,
    SoundAliasEntry, SoundSource, WeaponSpec, emit_fx_effect_461, emit_loaded_sound,
    emit_sound_alias_list, emit_weapon_461, emit_weapon_attachment_461, emit_xanim, emit_xmodel,
};
use super::replay::{INSERT, Replay};
use super::writer::ZoneBuilder;
use super::{Zone, export, fastfile, mapsrc, mapwrite};
use crate::iwd;
use crate::porting;
use crate::project::{BuildTarget, TargetGame, TargetKind, Workspace};
use anyhow::{Context, Result, bail};
use std::collections::{BTreeMap, BTreeSet, HashSet};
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
    /// `ignore,<name>` entries (either a stock zone name like `common_mp` or `kind,name`).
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

    /// Loads a manifest file and recursively expands `>include,<other>` directives.
    pub fn load_with_includes(path: &Path) -> Result<Self> {
        let mut visited = HashSet::new();
        Self::load_recursive(path, &mut visited)
    }

    fn load_recursive(path: &Path, visited: &mut HashSet<PathBuf>) -> Result<Self> {
        let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if !visited.insert(canon) {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading manifest {}", path.display()))?;
        let mut m = Self::parse(&text)
            .with_context(|| format!("parsing manifest {}", path.display()))?;
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let includes = m.includes.clone();
        for inc in includes {
            let inc_path = parent.join(&inc);
            let sub = Self::load_recursive(&inc_path, visited)
                .with_context(|| format!("expanding >include,{inc}"))?;
            if m.game.is_none() {
                m.game = sub.game;
            }
            m.iwds.extend(sub.iwds);
            m.ignores.extend(sub.ignores);
            m.assets.extend(sub.assets);
        }
        Ok(m)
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

/// Result of resolving transitive dependencies for a build target.
#[derive(Clone, Debug, Default)]
pub struct ClosureReport {
    pub target: String,
    /// Deduplicated `(kind, name)` pairs that will be compiled into the zone.
    pub resolved: Vec<(String, String, Option<PathBuf>)>,
    /// Assets skipped because they were matched by `ignore` rules or stock zones.
    pub ignored: Vec<(String, String)>,
    /// Missing or invalid asset diagnostics.
    pub validation: PreSaveReport,
}

impl ClosureReport {
    /// Concise multi-line closure report shared by CLI and GUI.
    #[must_use]
    pub fn summary(&self) -> String {
        let mut out = format!(
            "closure '{}': {} resolved asset(s), {} ignored, {} error(s), {} warning(s)",
            self.target,
            self.resolved.len(),
            self.ignored.len(),
            self.validation.errors(),
            self.validation.warnings(),
        );
        for issue in &self.validation.issues {
            out.push_str(&format!("\n  [{}] {}: {}", issue.severity.tag(), issue.area, issue.message));
        }
        out
    }
}

/// Outcome of building one project target.
#[derive(Clone, Debug, Default)]
pub struct BuildReport {
    pub target: String,
    pub manifest_assets: usize,
    pub manifest_ignores: usize,
    pub zone_out: Option<PathBuf>,
    /// Additional zones emitted (e.g. `mp_<map>_load.ff`, `mp_<map>_const.ff`).
    pub extra_zones: Vec<PathBuf>,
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
    #[must_use]
    pub fn summary(&self) -> String {
        let mut out = format!(
            "target '{}': {} manifest asset(s), {} ignore(s)",
            self.target, self.manifest_assets, self.manifest_ignores
        );
        if let Some(z) = &self.zone_out {
            out.push_str(&format!("\n  zone: {}", z.display()));
        }
        for ez in &self.extra_zones {
            out.push_str(&format!("\n  zone: {}", ez.display()));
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

/// Computes the transitive asset closure and pre-link diagnostics for one target without building.
pub fn check_closure(ws: &Workspace, name: Option<&str>) -> Result<ClosureReport> {
    let tgt = find_target(ws, name)?;
    let manifest_path = ws.resolve(&tgt.manifest);
    let manifest = ZoneManifest::load_with_includes(&manifest_path)?;
    Ok(resolve_closure(ws, &tgt.name, &manifest))
}

/// Builds a single named target inside `ws` (or the sole/first target if `name` is `None`).
pub fn build_target(ws: &Workspace, name: Option<&str>, opts: BuildOptions) -> Result<BuildReport> {
    let tgt = find_target(ws, name)?;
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

fn find_target<'a>(ws: &'a Workspace, name: Option<&str>) -> Result<&'a BuildTarget> {
    match name {
        Some(n) => ws
            .project
            .targets
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(n))
            .with_context(|| format!("unknown target '{n}' in project '{}'", ws.project.name)),
        None => ws
            .project
            .targets
            .first()
            .with_context(|| format!("project '{}' has no build targets", ws.project.name)),
    }
}

/// Search roots in priority order: `raw/`, `ported/`, and enabled `sources`.
fn asset_search_roots(ws: &Workspace) -> Vec<PathBuf> {
    let mut roots = vec![ws.raw_dir(), ws.ported_dir()];
    for src in &ws.project.sources {
        if src.enabled && src.path.is_dir() {
            roots.push(src.path.clone());
        }
    }
    roots
}

/// Resolves an asset file path across `raw/`, `ported/`, and enabled `sources`.
fn find_asset_file(ws: &Workspace, kind: &str, name: &str) -> Option<PathBuf> {
    let roots = asset_search_roots(ws);
    let clean = name.replace('\\', "/");
    let candidates: Vec<String> = match kind {
        "rawfile" | "stringtable" | "addonmapents" | "netconststrings" => vec![clean.clone()],
        "localize" | "localizedstrings" => vec![
            clean.clone(),
            format!("english/localizedstrings/{clean}.str"),
            format!("localizedstrings/{clean}.str"),
        ],
        "image" => vec![
            clean.clone(),
            format!("images/{clean}.iwi"),
            format!("images/{clean}.dds"),
            format!("images/{clean}.png"),
            format!("{clean}.iwi"),
            format!("{clean}.dds"),
            format!("{clean}.png"),
        ],
        "material" => vec![
            clean.clone(),
            format!("materials/{clean}.json"),
            format!("{clean}.json"),
        ],
        "xmodel" => vec![
            clean.clone(),
            format!("xmodel/{clean}.glb"),
            format!("xmodel/{clean}.xmodel_export"),
            format!("models/{clean}.glb"),
            format!("models/{clean}.xmodel_export"),
            format!("{clean}.glb"),
            format!("{clean}.xmodel_export"),
        ],
        "xanim" => vec![
            clean.clone(),
            format!("xanim/{clean}.xanim_export"),
            format!("anims/{clean}.xanim_export"),
            format!("{clean}.xanim_export"),
        ],
        "weapon" => vec![
            clean.clone(),
            format!("weapons/mp/{clean}.json"),
            format!("weapons/{clean}.json"),
            format!("{clean}.json"),
        ],
        "attachment" | "weaponattachment" => vec![
            clean.clone(),
            format!("attachments/{clean}.json"),
            format!("{clean}.json"),
        ],
        "fx" => vec![
            clean.clone(),
            format!("fx/{clean}.json"),
            format!("{clean}.json"),
        ],
        "loadedsound" => vec![
            clean.clone(),
            format!("sound/{clean}"),
            format!("sound/{clean}.wav"),
            format!("{clean}.wav"),
        ],
        "sound" => vec![
            clean.clone(),
            format!("soundaliases/{clean}.json"),
            format!("soundaliases/{clean}.csv"),
            format!("{clean}.json"),
        ],
        _ => vec![clean],
    };

    for root in &roots {
        for rel in &candidates {
            let p = root.join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Builds the ignore set from explicit `ignore,kind,name` entries and optional stock zone names.
fn build_ignore_set(manifest: &ZoneManifest) -> (HashSet<(String, String)>, BTreeSet<String>) {
    let mut exact = HashSet::new();
    let mut zones = BTreeSet::new();
    for entry in &manifest.ignores {
        if let Some((k, n)) = entry.split_once(',') {
            exact.insert((k.trim().to_ascii_lowercase(), n.trim().to_ascii_lowercase()));
        } else {
            zones.insert(entry.trim().to_ascii_lowercase());
        }
    }
    (exact, zones)
}

/// Computes transitive dependency closure for a manifest against `ws`.
fn resolve_closure(ws: &Workspace, target_name: &str, manifest: &ZoneManifest) -> ClosureReport {
    let (exact_ignores, _stock_zones) = build_ignore_set(manifest);
    let mut report = ClosureReport {
        target: target_name.to_string(),
        ..Default::default()
    };

    let mut queue: Vec<(String, String, bool)> = manifest
        .assets
        .iter()
        .map(|a| (a.kind.clone(), a.name.clone(), true))
        .collect();
    let mut seen: HashSet<(String, String)> = HashSet::new();

    while let Some((kind, name, required)) = queue.pop() {
        let key = (kind.to_ascii_lowercase(), name.to_ascii_lowercase());
        if exact_ignores.contains(&key) {
            report.ignored.push((kind, name));
            continue;
        }
        if !seen.insert(key) {
            continue;
        }

        // Inline localize `key=value` does not need a file on disk.
        if kind == "localize" && name.contains('=') {
            report.resolved.push((kind, name, None));
            continue;
        }

        let found = find_asset_file(ws, &kind, &name);
        if let Some(ref path) = found {
            // Pull transitive dependencies from JSON/model descriptors.
            match kind.as_str() {
                "material" => {
                    if let Ok(text) = std::fs::read_to_string(path)
                        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&text)
                        && let Some(arr) = val.get("textures").and_then(serde_json::Value::as_array)
                    {
                        for t in arr {
                            if let Some(img) = t.get("image").and_then(serde_json::Value::as_str) {
                                let clean = img.trim().trim_start_matches(',');
                                if !clean.is_empty() && !clean.starts_with('$') {
                                    queue.push(("image".into(), clean.to_string(), false));
                                }
                            }
                        }
                    }
                }
                "xmodel" => {
                    if let Ok(spec) = load_model_spec(&name, path) {
                        for m in spec.material_names() {
                            queue.push(("material".into(), m, false));
                        }
                    }
                }
                "weapon" => {
                    if let Ok(text) = std::fs::read_to_string(path)
                        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&text)
                    {
                        for field in ["view_model", "world_model"] {
                            if let Some(m) = val.get(field).and_then(serde_json::Value::as_str)
                                && !m.is_empty()
                            {
                                queue.push(("xmodel".into(), m.to_string(), false));
                            }
                        }
                        if let Some(fx) = val.get("muzzle_flash_fx").and_then(serde_json::Value::as_str)
                            && !fx.is_empty()
                        {
                            queue.push(("fx".into(), fx.to_string(), false));
                        }
                        if let Some(mat) = val.get("reticle_material").and_then(serde_json::Value::as_str)
                            && !mat.is_empty()
                        {
                            queue.push(("material".into(), mat.to_string(), false));
                        }
                        if let Some(snd) = val.get("fire_sound").and_then(serde_json::Value::as_str)
                            && !snd.is_empty()
                        {
                            queue.push(("sound".into(), snd.to_string(), false));
                        }
                        if let Some(anims) = val.get("anims").and_then(serde_json::Value::as_array) {
                            for a in anims {
                                if let Some(an) = a.get("name").and_then(serde_json::Value::as_str)
                                    && !an.is_empty()
                                {
                                    queue.push(("xanim".into(), an.to_string(), false));
                                }
                            }
                        }
                    }
                }
                "fx" => {
                    if let Ok(text) = std::fs::read_to_string(path)
                        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&text)
                        && let Some(elems) = val.get("elems").and_then(serde_json::Value::as_array)
                    {
                        for el in elems {
                            if let Some(m) = el.get("material").and_then(serde_json::Value::as_str)
                                && !m.is_empty()
                            {
                                queue.push(("material".into(), m.to_string(), false));
                            }
                            if let Some(m) = el.get("model").and_then(serde_json::Value::as_str)
                                && !m.is_empty()
                            {
                                queue.push(("xmodel".into(), m.to_string(), false));
                            }
                        }
                    }
                }
                "sound" => {
                    if let Ok(text) = std::fs::read_to_string(path)
                        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&text)
                        && let Some(arr) = val.get("entries").and_then(serde_json::Value::as_array)
                    {
                        for e in arr {
                            if let Some(ls) = e.get("loaded_sound").and_then(serde_json::Value::as_str)
                                && !ls.is_empty()
                            {
                                queue.push(("loadedsound".into(), ls.to_string(), false));
                            }
                        }
                    }
                }
                _ => {}
            }
            report.resolved.push((kind, name, found));
        } else if required {
            report.validation.push_error(
                format!("{kind}:{name}"),
                format!("asset '{name}' ({kind}) not found under raw/, ported/, or configured sources"),
            );
        } else {
            report.validation.push_warn(
                format!("{kind}:{name}"),
                format!("transitive dependency '{name}' ({kind}) not found locally (assuming stock or placeholder)"),
            );
        }
    }

    report
}

fn load_model_spec(name: &str, path: &Path) -> Result<ModelSpec> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "glb" {
        let raw = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        ModelSpec::from_glb(name, &raw)
    } else {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        ModelSpec::from_xmodel_export(name, &text)
    }
}

/// Compiles a standalone CoDOL 3.19 / QA `mod.ff` zone image from `manifest` without a stock `base_zone`.
fn compile_standalone_mod(
    ws: &Workspace,
    tgt: &BuildTarget,
    manifest: &ZoneManifest,
    report: &mut BuildReport,
) -> Result<(Vec<u8>, u32, Vec<(String, Vec<u8>)>)> {
    let version = match ws.project.target {
        TargetGame::CodolQa => fastfile::VERSION_QA,
        _ => fastfile::VERSION_319,
    };

    let closure = resolve_closure(ws, &tgt.name, manifest);
    let pre_errors = closure.validation.errors();
    report.pre_validation = Some(closure.validation.clone());
    if pre_errors > 0 {
        bail!("pre-link closure check failed with {pre_errors} error(s)");
    }

    let mut zb = ZoneBuilder::new_empty(version);
    let mut loose_iwis: Vec<(String, Vec<u8>)> = Vec::new();
    let mut image_idx: BTreeMap<String, usize> = BTreeMap::new();
    let mut techset_idx: BTreeMap<String, usize> = BTreeMap::new();
    let mut material_idx: BTreeMap<String, usize> = BTreeMap::new();
    let mut model_idx: BTreeMap<String, usize> = BTreeMap::new();
    let mut fx_idx: BTreeMap<String, usize> = BTreeMap::new();
    let mut loaded_snd_idx: BTreeMap<String, usize> = BTreeMap::new();

    // Helper: ensure a techset named reference exists in `zb`.
    let ensure_techset = |zb: &mut ZoneBuilder, map: &mut BTreeMap<String, usize>, ts_name: &str| -> usize {
        let key = ts_name.trim().trim_start_matches(',').to_ascii_lowercase();
        if let Some(&idx) = map.get(&key) {
            return idx;
        }
        let idx = zb.push_asset(TYPE_TECHSET, INSERT, compile_techset_ref(ts_name));
        map.insert(key, idx);
        idx
    };

    // Pass 1: Images
    for (kind, name, path_opt) in &closure.resolved {
        if kind != "image" {
            continue;
        }
        let key = name.to_ascii_lowercase();
        if image_idx.contains_key(&key) {
            continue;
        }
        let compiled = if let Some(path) = path_opt {
            let raw = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            match ext.as_str() {
                "iwi" => compile_image_from_iwi(name, &raw, 2, false)?,
                "dds" => compile_image_from_dds(name, &raw, 2, false)?,
                _ => compile_image_from_png(name, &raw, 2, false)?,
            }
        } else {
            compile_image_placeholder(name, 2)
        };
        if let Some(iwi) = compiled.loose_iwi9 {
            loose_iwis.push((name.clone(), iwi));
        }
        let idx = zb.push_asset(TYPE_IMAGE, INSERT, compiled.bytes);
        image_idx.insert(key, idx);
    }

    // Pass 2: Materials
    for (kind, name, path_opt) in &closure.resolved {
        if kind != "material" {
            continue;
        }
        let key = name.to_ascii_lowercase();
        if material_idx.contains_key(&key) {
            continue;
        }
        let Some(path) = path_opt else { continue };
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let val: serde_json::Value = serde_json::from_str(&text)
            .with_context(|| format!("parsing material JSON {}", path.display()))?;
        let mat_name = val.get("name").and_then(serde_json::Value::as_str).unwrap_or(name);
        let raw_ts = val.get("techset").and_then(serde_json::Value::as_str);

        let mut tex_specs = Vec::new();
        let mut has_normal = false;
        let mut has_spec = false;
        if let Some(arr) = val.get("textures").and_then(serde_json::Value::as_array) {
            for t in arr {
                let semantic = t.get("semantic").and_then(serde_json::Value::as_u64).unwrap_or(2) as u8;
                let sampler = t.get("sampler").and_then(serde_json::Value::as_u64).unwrap_or(0x09) as u8;
                if semantic == 5 {
                    has_normal = true;
                }
                if semantic == 8 {
                    has_spec = true;
                }
                let img_name = t
                    .get("image")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .trim_start_matches(',');
                if img_name.is_empty() {
                    continue;
                }
                let img_key = img_name.to_ascii_lowercase();
                let img_asset = if let Some(&idx) = image_idx.get(&img_key) {
                    idx
                } else {
                    let ph = compile_image_placeholder(img_name, semantic);
                    let idx = zb.push_asset(TYPE_IMAGE, INSERT, ph.bytes);
                    image_idx.insert(img_key, idx);
                    idx
                };
                let slot_name = match semantic {
                    5 => "normalMap",
                    8 => "specularMap",
                    _ => "colorMap",
                };
                tex_specs.push(MaterialTexSpec {
                    name: slot_name.into(),
                    semantic,
                    sampler,
                    image_asset_idx: img_asset,
                });
            }
        }

        let mut const_specs = Vec::new();
        if let Some(arr) = val.get("constants").and_then(serde_json::Value::as_array) {
            for c in arr {
                let cname = c.get("name").and_then(serde_json::Value::as_str).unwrap_or("");
                if cname.is_empty() {
                    continue;
                }
                let mut v = [0.0f32; 4];
                if let Some(vals) = c.get("value").and_then(serde_json::Value::as_array) {
                    for (k, item) in vals.iter().take(4).enumerate() {
                        v[k] = item.as_f64().unwrap_or(0.0) as f32;
                    }
                }
                const_specs.push(MaterialConstSpec { name: cname.to_string(), value: v });
            }
        }

        let remapped_ts = porting::remap_techset_for_codol(raw_ts, has_normal, has_spec);
        let ts_asset = ensure_techset(&mut zb, &mut techset_idx, remapped_ts);
        let is_2d = remapped_ts == "2d";
        let mut spec = if is_2d {
            MaterialSpec {
                name: mat_name.to_string(),
                sort_key: 48,
                camera_region: 5,
                surface_type_bits: 0,
                game_flags: 0x10,
                textures: tex_specs,
                constants: const_specs,
                state_bits: vec![[0, 0]],
                is_2d: true,
            }
        } else {
            let mut m = MaterialSpec::lit_opaque(mat_name, tex_specs);
            m.constants = const_specs;
            m
        };
        if let Some(sk) = val.get("sort_key").and_then(serde_json::Value::as_u64) {
            spec.sort_key = sk as u8;
        }
        let (mat_bytes, mat_refs) = compile_material(&spec, ts_asset)?;
        let idx = zb.push_linked(TYPE_MATERIAL, INSERT, mat_bytes, mat_refs, Vec::new(), Vec::new());
        material_idx.insert(key, idx);
    }

    // Pass 3: XModels
    for (kind, name, path_opt) in &closure.resolved {
        if kind != "xmodel" {
            continue;
        }
        let Some(path) = path_opt else { continue };
        let spec = load_model_spec(name, path)?;
        let idx = emit_xmodel(&mut zb, &spec, &material_idx)?;
        model_idx.insert(name.to_ascii_lowercase(), idx);
    }

    // Pass 4: XAnims
    for (kind, name, path_opt) in &closure.resolved {
        if kind != "xanim" {
            continue;
        }
        let Some(path) = path_opt else { continue };
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let spec = AnimSpec::from_xanim_export(name, &text)?;
        let _ = emit_xanim(&mut zb, &spec)?;
    }

    // Pass 5: LoadedSounds & SoundAliasLists
    for (kind, name, path_opt) in &closure.resolved {
        if kind != "loadedsound" {
            continue;
        }
        let Some(path) = path_opt else { continue };
        let raw = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let spec = LoadedSoundSpec::from_wav(name, &raw)?;
        let idx = emit_loaded_sound(&mut zb, &spec)?;
        loaded_snd_idx.insert(name.to_ascii_lowercase(), idx);
    }
    for (kind, name, path_opt) in &closure.resolved {
        if kind != "sound" {
            continue;
        }
        let Some(path) = path_opt else { continue };
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let val: serde_json::Value = serde_json::from_str(&text)
            .with_context(|| format!("parsing sound JSON {}", path.display()))?;
        let mut entries = Vec::new();
        if let Some(arr) = val.get("entries").and_then(serde_json::Value::as_array) {
            for e in arr {
                let aname = e.get("name").and_then(serde_json::Value::as_str).unwrap_or(name);
                let source = if let Some(ls) = e.get("loaded_sound").and_then(serde_json::Value::as_str)
                    && let Some(&ls_i) = loaded_snd_idx.get(&ls.to_ascii_lowercase())
                {
                    SoundSource::Loaded(ls_i)
                } else {
                    SoundSource::Streamed {
                        dir: e.get("dir").and_then(serde_json::Value::as_str).unwrap_or("").to_string(),
                        file: e.get("file").and_then(serde_json::Value::as_str).unwrap_or(aname).to_string(),
                    }
                };
                entries.push(SoundAliasEntry {
                    alias_name: aname.to_string(),
                    source,
                    vol_min: e.get("vol_min").and_then(serde_json::Value::as_f64).unwrap_or(0.9) as f32,
                    vol_max: e.get("vol_max").and_then(serde_json::Value::as_f64).unwrap_or(1.0) as f32,
                    pitch_min: e.get("pitch_min").and_then(serde_json::Value::as_f64).unwrap_or(1.0) as f32,
                    pitch_max: e.get("pitch_max").and_then(serde_json::Value::as_f64).unwrap_or(1.0) as f32,
                    dist_min: e.get("dist_min").and_then(serde_json::Value::as_f64).unwrap_or(200.0) as f32,
                    dist_max: e.get("dist_max").and_then(serde_json::Value::as_f64).unwrap_or(2000.0) as f32,
                });
            }
        }
        let _ = emit_sound_alias_list(&mut zb, name, &entries)?;
    }

    // Pass 6: FxEffectDef
    for (kind, name, path_opt) in &closure.resolved {
        if kind != "fx" {
            continue;
        }
        let Some(path) = path_opt else { continue };
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let val: serde_json::Value = serde_json::from_str(&text)
            .with_context(|| format!("parsing fx JSON {}", path.display()))?;
        let mut elems = Vec::new();
        if let Some(arr) = val.get("elems").and_then(serde_json::Value::as_array) {
            for el in arr {
                let elem_type = el.get("type").and_then(serde_json::Value::as_u64).unwrap_or(0) as u8;
                let life_msec = el.get("life_msec").and_then(serde_json::Value::as_i64).unwrap_or(200) as i32;
                let mat = el
                    .get("material")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|m| material_idx.get(&m.to_ascii_lowercase()).copied());
                let mdl = el
                    .get("model")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|m| model_idx.get(&m.to_ascii_lowercase()).copied());
                let snd = el.get("sound").and_then(serde_json::Value::as_str).map(str::to_string);
                elems.push(FxElemSpec { elem_type, life_msec, material_asset: mat, model_asset: mdl, sound_name: snd });
            }
        }
        let idx = emit_fx_effect_461(&mut zb, &FxSpec { name: name.clone(), flags: 0, elems })?;
        fx_idx.insert(name.to_ascii_lowercase(), idx);
    }

    // Pass 7: Weapons & Attachments
    for (kind, name, path_opt) in &closure.resolved {
        if kind == "weapon" {
            let Some(path) = path_opt else { continue };
            let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
            let val: serde_json::Value = serde_json::from_str(&text)
                .with_context(|| format!("parsing weapon JSON {}", path.display()))?;
            let mut anims = Vec::new();
            if let Some(arr) = val.get("anims").and_then(serde_json::Value::as_array) {
                for a in arr {
                    let slot = a.get("slot").and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
                    if let Some(an) = a.get("name").and_then(serde_json::Value::as_str) {
                        anims.push((slot, an.to_string()));
                    }
                }
            }
            let spec = WeaponSpec {
                name: val.get("name").and_then(serde_json::Value::as_str).unwrap_or(name).to_string(),
                display_name: val.get("display_name").and_then(serde_json::Value::as_str).unwrap_or("").to_string(),
                view_model_asset: val
                    .get("view_model")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|m| model_idx.get(&m.to_ascii_lowercase()).copied()),
                world_model_asset: val
                    .get("world_model")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|m| model_idx.get(&m.to_ascii_lowercase()).copied()),
                muzzle_flash_fx_asset: val
                    .get("muzzle_flash_fx")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|f| fx_idx.get(&f.to_ascii_lowercase()).copied()),
                reticle_material_asset: val
                    .get("reticle_material")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|m| material_idx.get(&m.to_ascii_lowercase()).copied()),
                fire_sound_alias: val.get("fire_sound").and_then(serde_json::Value::as_str).map(str::to_string),
                anims,
            };
            let _ = emit_weapon_461(&mut zb, &spec)?;
        } else if kind == "attachment" || kind == "weaponattachment" {
            let Some(path) = path_opt else { continue };
            let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
            let val: serde_json::Value = serde_json::from_str(&text)
                .with_context(|| format!("parsing attachment JSON {}", path.display()))?;
            let mut fields = Vec::new();
            if let Some(arr) = val.get("fields").and_then(serde_json::Value::as_array) {
                for f in arr {
                    let ty = f.get("type").and_then(serde_json::Value::as_u64).unwrap_or(0) as u8;
                    let id = f.get("id").and_then(serde_json::Value::as_u64).unwrap_or(0) as u16;
                    let aval = if let Some(s) = f.get("str").and_then(serde_json::Value::as_str) {
                        AttachmentValue::Str(s.to_string())
                    } else if let Some(fl) = f.get("float").and_then(serde_json::Value::as_f64) {
                        AttachmentValue::Float(fl as f32)
                    } else {
                        AttachmentValue::Int(f.get("int").and_then(serde_json::Value::as_i64).unwrap_or(0) as i32)
                    };
                    fields.push((ty, id, aval));
                }
            }
            let _ = emit_weapon_attachment_461(&mut zb, &AttachmentSpec { name: name.clone(), fields })?;
        }
    }

    // Pass 8: RawFiles, LocalizeEntries, StringTables, AddonMapEnts, NetConstStrings
    for (kind, name, path_opt) in &closure.resolved {
        match kind.as_str() {
            "rawfile" => {
                let Some(path) = path_opt else { continue };
                let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
                let compress = !name.ends_with(".cfg") && !name.ends_with(".vision");
                let bytes = compile_rawfile(name, &data, compress)?;
                zb.push_asset(TYPE_RAWFILE, INSERT, bytes);
            }
            "localize" | "localizedstrings" => {
                if let Some((k, v)) = name.split_once('=') {
                    zb.push_asset(TYPE_LOCALIZE, INSERT, compile_localize(k.trim(), v.trim()));
                } else if let Some(path) = path_opt {
                    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
                    for (k, v) in parse_str_file(&text) {
                        zb.push_asset(TYPE_LOCALIZE, INSERT, compile_localize(&k, &v));
                    }
                }
            }
            "stringtable" => {
                let Some(path) = path_opt else { continue };
                let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
                let rows = parse_csv(&text);
                let bytes = compile_string_table(name, &rows)?;
                zb.push_asset(TYPE_STRINGTABLE, INSERT, bytes);
            }
            "addonmapents" => {
                let Some(path) = path_opt else { continue };
                let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
                zb.push_asset(TYPE_ADDON_MAP_ENTS, INSERT, compile_addon_map_ents_319(name, &text));
            }
            "netconststrings" => {
                let Some(path) = path_opt else { continue };
                let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
                let entries: Vec<String> = text
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty() && !l.starts_with("//"))
                    .map(str::to_string)
                    .collect();
                let cat = if name.contains("vfx") {
                    3
                } else if name.contains("mat") {
                    1
                } else {
                    0
                };
                zb.push_asset(TYPE_NET_CONST_STRINGS, INSERT, compile_net_const_strings(name, cat, &entries));
            }
            _ => {}
        }
    }

    // Auto-emit NetConstStrings for models/fx in v461 if any were compiled.
    if version == fastfile::VERSION_319 {
        if !model_idx.is_empty() {
            let names: Vec<String> = model_idx.keys().cloned().collect();
            zb.push_asset(TYPE_NET_CONST_STRINGS, INSERT, compile_net_const_strings("ncs_mdl_mod", 0, &names));
        }
        if !fx_idx.is_empty() {
            let names: Vec<String> = fx_idx.keys().cloned().collect();
            zb.push_asset(TYPE_NET_CONST_STRINGS, INSERT, compile_net_const_strings("ncs_vfx_mod", 3, &names));
        }
    }

    let built = zb.build_standalone()?;
    if built.dangling > 0 {
        bail!("standalone zone build left {} dangling reference(s)", built.dangling);
    }

    let built_zone = Zone::from_image(version, built.image.clone())?;
    // Full Replay readback verification.
    let mut replay = Replay::new(&built_zone)
        .map_err(|f| anyhow::anyhow!("replay prefix failed: {} at {:#x}", f.what, f.at))?;
    for i in 0..built_zone.assets.len() {
        replay
            .replay_asset(&built_zone, i)
            .map_err(|f| anyhow::anyhow!("replay asset {i} failed: {} at {:#x}", f.what, f.at))?;
    }
    if !replay.dangling_references().is_empty() {
        bail!("replay readback found {} dangling reference(s)", replay.dangling_references().len());
    }

    if let Some(backend) = backend::backend_for(ws.project.target) {
        let post = backend.validate_zone(&built_zone);
        let post_errors = post.errors();
        report.post_validation = Some(post);
        let empty_baseline = Zone {
            version,
            data: Vec::new(),
            block_sizes: [0; 8],
            string_count: 0,
            table_offset: 0,
            assets: Vec::new(),
        };
        report.diff = Some(backend.diff_zones(&empty_baseline, &built_zone));
        if post_errors > 0 {
            bail!("post-build zone validation failed with {post_errors} error(s)");
        }
    }

    report.notes.push(format!(
        "compiled standalone v{version} zone: {} asset(s), {} script string(s), {} relocated ref(s), 0 dangling",
        built_zone.assets.len(),
        built_zone.string_count,
        built.relocated,
    ));

    Ok((built.image, version, loose_iwis))
}

/// Seals a zone image into an unsigned `IWffu100` fastfile using `base_game`'s archive key & header,
/// or returns `Ok(None)` when `base_game` is not configured.
pub(crate) fn try_seal_for_workspace(ws: &Workspace, image: &[u8], version: u32) -> Result<Option<Vec<u8>>> {
    let Some(base_game) = ws.project.base_game.as_deref() else {
        return Ok(None);
    };
    if !base_game.is_dir() {
        return Ok(None);
    }
    let Ok(key) = export::find_key(base_game) else {
        return Ok(None);
    };
    for ff in export::zone_files(base_game) {
        if let Ok(container) = fastfile::container_from_header(&ff, &key) {
            let sealed = fastfile::seal(image, version, &container)?;
            return Ok(Some(sealed));
        }
    }
    Ok(None)
}

fn build_one(ws: &Workspace, tgt: &BuildTarget, opts: BuildOptions) -> Result<BuildReport> {
    let manifest_path = ws.resolve(&tgt.manifest);
    let manifest = ZoneManifest::load_with_includes(&manifest_path)?;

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

    let mut extra_iwd_entries: Vec<iwd::Entry> = Vec::new();

    // 1. Build fastfile:
    //    (a) Stock-zone patch mode when `base_zone` is declared.
    //    (b) Standalone custom usermap triplet when `kind == TargetKind::Map && base_zone.is_none()`.
    //    (c) Standalone `mod.ff` compiler when `base_zone.is_none()` and manifest has assets.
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
    } else if tgt.kind == TargetKind::Map {
        let usermap = super::usermap::build_usermap_triplet(ws, tgt, &manifest, opts)?;
        report.pre_validation = usermap.pre_validation;
        report.post_validation = usermap.post_validation;
        report.diff = usermap.diff;
        report.zone_out = Some(usermap.main_ff);
        report.extra_zones.push(usermap.load_ff);
        report.extra_zones.push(usermap.const_ff);
        report.notes.extend(usermap.notes);
    } else if !manifest.assets.is_empty() && ws.project.target.is_codol() {
        let (image, version, loose_iwis) = compile_standalone_mod(ws, tgt, &manifest, &mut report)?;
        for (img_name, bytes) in loose_iwis {
            let size = bytes.len() as u64;
            extra_iwd_entries.push(iwd::Entry {
                path: format!("images/{img_name}.iwi"),
                source: iwd::Source::Bytes(std::sync::Arc::new(bytes)),
                size,
            });
        }
        let out_path = ws.build_dir().join(format!("{}.ff", tgt.name));
        if !opts.dry_run {
            if let Some(sealed) = try_seal_for_workspace(ws, &image, version)? {
                std::fs::write(&out_path, sealed)
                    .with_context(|| format!("writing {}", out_path.display()))?;
            } else {
                std::fs::write(&out_path, &image)
                    .with_context(|| format!("writing {}", out_path.display()))?;
                report.notes.push(
                    "wrote unsealed zone image (configure base_game with CoDOL archive key to seal IWffu100 fastfile)"
                        .to_string(),
                );
            }
        }
        report.zone_out = Some(out_path);
    }

    // 2. Pack raw/ overrides (and any loose IWI v9 files) into an .iwd when requested.
    if tgt.pack_iwd || !extra_iwd_entries.is_empty() {
        let raw_dir = ws.raw_dir();
        let mut entries = if raw_dir.is_dir() {
            iwd::add_dir(&raw_dir, &iwd::AddOptions::default())?
        } else {
            Vec::new()
        };
        entries.extend(extra_iwd_entries);
        if !entries.is_empty() {
            let iwd_path = ws.build_dir().join(format!("{}.iwd", tgt.name));
            report.iwd_files = entries.len();
            if !opts.dry_run {
                iwd::write(&entries, &iwd_path, iwd::WriteOptions::default())?;
            }
            report.iwd_out = Some(iwd_path);
        } else if tgt.pack_iwd {
            report.notes.push("pack_iwd enabled, but raw/ is empty".to_string());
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
        let all_outputs = report
            .zone_out
            .iter()
            .chain(report.extra_zones.iter())
            .chain(report.iwd_out.iter());
        for src in all_outputs {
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

    #[test]
    fn standalone_mod_ff_compiles_tier1_and_tier2_with_transitive_closure() {
        let root = temp_dir("standalone_mod");
        let ws = Workspace::init(&root, "codol_mod", TargetGame::Codol319, None, None).unwrap();

        // Populate raw/ and ported/ with script, csv, str, png, material json, and xmodel_export.
        std::fs::create_dir_all(ws.raw_dir().join("maps/mp")).unwrap();
        std::fs::write(ws.raw_dir().join("maps/mp/_mod.gsc"), "init() { level.ok = 1; }\n").unwrap();
        std::fs::create_dir_all(ws.raw_dir().join("mp")).unwrap();
        std::fs::write(ws.raw_dir().join("mp/mod_table.csv"), "k,v\n1,alpha\n").unwrap();
        std::fs::create_dir_all(ws.ported_dir().join("images")).unwrap();
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([80, 160, 240, 255]));
        img.save(ws.ported_dir().join("images/crate_col.png")).unwrap();
        std::fs::create_dir_all(ws.ported_dir().join("materials")).unwrap();
        std::fs::write(
            ws.ported_dir().join("materials/mtl_crate.json"),
            r#"{"name":"mtl_crate","techset":"mc_l_sm_r0c0","textures":[{"semantic":2,"sampler":9,"image":"crate_col"}]}"#,
        )
        .unwrap();

        let manifest = "\
>game,codol-3.19
ignore,rawfile,maps/mp/ignored.gsc
rawfile,maps/mp/_mod.gsc
rawfile,maps/mp/ignored.gsc
stringtable,mp/mod_table.csv
localize,MOD_NAME=Atlas Mod
material,mtl_crate
";
        std::fs::write(ws.zone_source_dir().join("mod.zone"), manifest).unwrap();

        // Check transitive closure first: material -> image pulled automatically.
        let cl = check_closure(&ws, Some("mod")).unwrap();
        assert!(cl.validation.is_ok(), "closure errors: {:?}", cl.validation.issues);
        assert_eq!(cl.ignored.len(), 1);
        assert!(cl.resolved.iter().any(|(k, n, _)| k == "image" && n == "crate_col"));

        // Build standalone mod.ff and verify Replay readback.
        let rep = build_target(&ws, Some("mod"), BuildOptions::default()).unwrap();
        let out_ff = rep.zone_out.expect("zone_out should be set");
        assert!(out_ff.is_file());
        let raw_img = std::fs::read(&out_ff).unwrap();
        let zone = Zone::from_image(fastfile::VERSION_319, raw_img).unwrap();
        assert!(zone.assets.len() >= 5);
        let mut r = Replay::new(&zone).unwrap();
        for i in 0..zone.assets.len() {
            r.replay_asset(&zone, i).unwrap();
        }
        assert!(r.dangling_references().is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }
}
