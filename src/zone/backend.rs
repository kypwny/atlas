//! Engine-agnostic `TargetBackend` contract and pre-save/pre-link validation.
//!
//! Readers across Atlas produce canonical asset and map representations (`MapSource`, models,
//! images, sounds, weapons). Writers, validators, and live-link adapters implement
//! [`TargetBackend`] so Call of Duty Online (3.19 and QA) can be built out end-to-end first
//! before adding IW3, IW4, IW5, and T6 backends on the same interface.

use super::addon;
use super::mapsrc::MapSource;
use super::ncs;
use super::Zone;
use crate::project::TargetGame;
use std::collections::{BTreeMap, BTreeSet};

/// CoD engine world bounds sanity limit (standard Radiant playable bounds are ±65536).
pub const WORLD_BOUND_LIMIT: f64 = 65_536.0;

/// What operations a [`TargetBackend`] currently implements.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub read_zones: bool,
    pub write_map_edits: bool,
    pub link_from_manifest: bool,
    pub validate_zone: bool,
    pub live_link: bool,
}

impl Capabilities {
    pub fn describe(self) -> String {
        let mut items = Vec::new();
        if self.read_zones {
            items.push("read");
        }
        if self.validate_zone {
            items.push("validate");
        }
        if self.write_map_edits {
            items.push("map-edit");
        }
        if self.link_from_manifest {
            items.push("link");
        }
        if self.live_link {
            items.push("live-link");
        }
        if items.is_empty() {
            "none".to_string()
        } else {
            items.join(", ")
        }
    }
}

/// Severity level for pre-save / pre-link validation issues.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IssueSeverity {
    Warn,
    Error,
}

impl IssueSeverity {
    pub fn tag(self) -> &'static str {
        match self {
            IssueSeverity::Warn => "WARN",
            IssueSeverity::Error => "ERR",
        }
    }
}

/// One diagnostic reported by a [`TargetBackend`] validator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationIssue {
    pub severity: IssueSeverity,
    pub area: String,
    pub message: String,
}

/// Result of running pre-save or pre-link integrity checks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreSaveReport {
    pub issues: Vec<ValidationIssue>,
}

impl PreSaveReport {
    pub fn errors(&self) -> usize {
        self.issues.iter().filter(|i| i.severity == IssueSeverity::Error).count()
    }

    pub fn warnings(&self) -> usize {
        self.issues.iter().filter(|i| i.severity == IssueSeverity::Warn).count()
    }

    pub fn is_ok(&self) -> bool {
        self.errors() == 0
    }

    pub fn push_error(&mut self, area: impl Into<String>, message: impl Into<String>) {
        self.issues.push(ValidationIssue {
            severity: IssueSeverity::Error,
            area: area.into(),
            message: message.into(),
        });
    }

    pub fn push_warn(&mut self, area: impl Into<String>, message: impl Into<String>) {
        self.issues.push(ValidationIssue {
            severity: IssueSeverity::Warn,
            area: area.into(),
            message: message.into(),
        });
    }

    pub fn merge(&mut self, other: PreSaveReport) {
        self.issues.extend(other.issues);
    }
}

/// Stock-vs-built summary diff between two inflated zone images (modelled on `x64-zt`'s `zone_diff`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ZoneDiff {
    pub stock_bytes: usize,
    pub built_bytes: usize,
    pub stock_assets: usize,
    pub built_assets: usize,
    pub stock_strings: usize,
    pub built_strings: usize,
    /// Per asset type: `(stock_count, built_count)`.
    pub by_type: BTreeMap<u32, (usize, usize)>,
}

impl ZoneDiff {
    pub fn byte_delta(&self) -> isize {
        self.built_bytes as isize - self.stock_bytes as isize
    }

    pub fn asset_delta(&self) -> isize {
        self.built_assets as isize - self.stock_assets as isize
    }

    pub fn changed_types(&self) -> Vec<(u32, usize, usize)> {
        self.by_type
            .iter()
            .filter_map(|(&ty, &(a, b))| (a != b).then_some((ty, a, b)))
            .collect()
    }
}

/// Per-title SDK backend contract.
pub trait TargetBackend {
    fn target(&self) -> TargetGame;
    fn capabilities(&self) -> Capabilities;

    /// Runs integrity checks against an in-memory map document before writing a zone.
    fn validate_map(&self, map: &MapSource) -> PreSaveReport {
        validate_map_source(map)
    }

    /// Runs target-specific integrity checks against an inflated zone image.
    fn validate_zone(&self, _zone: &Zone) -> PreSaveReport {
        PreSaveReport::default()
    }

    /// Compares a stock zone image against a built/edited zone image.
    fn diff_zones(&self, stock: &Zone, built: &Zone) -> ZoneDiff {
        diff_zone_images(stock, built)
    }
}

/// Reference SDK backend for Call of Duty Online (3.19 and QA 3.3.3.3).
#[derive(Clone, Copy, Debug)]
pub struct CodolBackend {
    target: TargetGame,
}

impl CodolBackend {
    pub fn new(target: TargetGame) -> Self {
        Self { target }
    }
}

impl TargetBackend for CodolBackend {
    fn target(&self) -> TargetGame {
        self.target
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            read_zones: true,
            write_map_edits: true,
            link_from_manifest: false,
            validate_zone: true,
            live_link: false,
        }
    }

    fn validate_zone(&self, zone: &Zone) -> PreSaveReport {
        let mut report = PreSaveReport::default();

        // Check AddonMapEnts (type 42) records.
        for (i, a) in zone.assets.iter().enumerate().filter(|(_, a)| a.asset_type == addon::TYPE) {
            let slice = &zone.data[a.start..a.start + a.extent];
            if let Err(e) = addon::read(slice) {
                report.push_error(
                    format!("addon:{i}"),
                    format!("type-42 AddonMapEnts failed validation: {e}"),
                );
            }
        }

        // Check NetConstStrings (type 44) pools, unresolved pointers, and category capacities.
        match ncs::read(zone) {
            Err(e) => {
                report.push_error("ncs", format!("failed to read type-44 NetConstStrings: {e:#}"));
            }
            Ok(ncs_data) => {
                if ncs_data.malformed > 0 {
                    report.push_error(
                        "ncs",
                        format!("{} malformed type-44 NetConstStrings asset(s)", ncs_data.malformed),
                    );
                }
                if ncs_data.unresolved > 0 {
                    report.push_warn(
                        "ncs",
                        format!("{} unresolved NetConstStrings pointer(s)", ncs_data.unresolved),
                    );
                }
                for (cat_idx, cat) in ncs_data.categories.iter().enumerate() {
                    if let Some(layout) = ncs::LAYOUT.get(cat_idx)
                        && layout.capacity > 0
                    {
                        let mut unique = BTreeSet::new();
                        for name in cat.names() {
                            unique.insert(name.to_ascii_lowercase());
                        }
                        if unique.len() as u32 > layout.capacity {
                            report.push_error(
                                format!("ncs:{}", layout.name),
                                format!(
                                    "category '{}' has {} unique entries, exceeding capacity {}",
                                    layout.name,
                                    unique.len(),
                                    layout.capacity
                                ),
                            );
                        }
                    }
                }
            }
        }

        report
    }
}

/// Returns the [`TargetBackend`] implementation for `target`, if available.
pub fn backend_for(target: TargetGame) -> Option<Box<dyn TargetBackend>> {
    match target {
        TargetGame::Codol319 | TargetGame::CodolQa => Some(Box::new(CodolBackend::new(target))),
        TargetGame::Iw3 | TargetGame::Iw4 | TargetGame::Iw5 | TargetGame::T6 => None,
    }
}

/// Engine-agnostic pre-save audit for a [`MapSource`] (modelled on `x64-zt`'s `map_ents_builder` checks).
pub fn validate_map_source(map: &MapSource) -> PreSaveReport {
    let mut report = PreSaveReport::default();

    let submodel_ids: BTreeSet<u32> = map.submodels.iter().map(|(id, _)| *id).collect();
    let mut has_worldspawn = false;

    for (i, ent) in map.entities.iter().enumerate() {
        let Some(class) = ent.get("classname").map(str::trim).filter(|s| !s.is_empty()) else {
            report.push_error(format!("entity:{i}"), "missing or empty classname");
            continue;
        };
        if class.eq_ignore_ascii_case("worldspawn") {
            has_worldspawn = true;
        }
        if let Some(model) = ent.get("model").map(str::trim)
            && let Some(num) = model.strip_prefix('*')
        {
            match num.parse::<u32>() {
                Ok(id) => {
                    if !submodel_ids.contains(&id) {
                        report.push_error(
                            format!("entity:{i}"),
                            format!("{class} references missing brush submodel '*{id}'"),
                        );
                    }
                }
                Err(_) => {
                    report.push_error(
                        format!("entity:{i}"),
                        format!("{class} has malformed brush submodel reference '{model}'"),
                    );
                }
            }
        }
        if let Some(origin_str) = ent.get("origin") {
            let parts: Vec<f64> = origin_str
                .split_whitespace()
                .filter_map(|p| p.parse::<f64>().ok())
                .collect();
            if parts.len() != 3 || !parts.iter().all(|v| v.is_finite()) {
                report.push_error(
                    format!("entity:{i}"),
                    format!("{class} has invalid origin '{origin_str}'"),
                );
            } else if parts.iter().any(|v| v.abs() > WORLD_BOUND_LIMIT) {
                report.push_warn(
                    format!("entity:{i}"),
                    format!("{class} origin {parts:?} is outside ±{WORLD_BOUND_LIMIT}"),
                );
            }
        }
    }

    if !map.entities.is_empty() && !has_worldspawn {
        report.push_error("entities", "missing worldspawn entity (entity 0)");
    }

    for (i, sm) in map.models.iter().enumerate() {
        if sm.name.trim().is_empty() {
            report.push_error(format!("static:{i}"), "static model has empty name");
        }
        if !sm.origin.iter().all(|v| v.is_finite()) {
            report.push_error(format!("static:{i}"), format!("{} has non-finite origin", sm.name));
        } else if sm.origin.iter().any(|v| v.abs() > WORLD_BOUND_LIMIT) {
            report.push_warn(
                format!("static:{i}"),
                format!("{} origin {:?} is outside ±{WORLD_BOUND_LIMIT}", sm.name, sm.origin),
            );
        }
        if !sm.scale.is_finite() || sm.scale <= 0.0 {
            report.push_error(
                format!("static:{i}"),
                format!("{} has invalid scale {}", sm.name, sm.scale),
            );
        }
    }

    for (i, brush) in map.world.iter().enumerate() {
        if brush.sides.len() < 4 {
            report.push_error(
                format!("brush:world:{i}"),
                format!("brush has only {} side(s); convex volume needs at least 4", brush.sides.len()),
            );
        }
    }
    for (sub_id, brushes) in &map.submodels {
        for (i, brush) in brushes.iter().enumerate() {
            if brush.sides.len() < 4 {
                report.push_error(
                    format!("brush:*{sub_id}:{i}"),
                    format!("submodel brush has only {} side(s); convex volume needs at least 4", brush.sides.len()),
                );
            }
        }
    }

    report
}

/// Computes a stock-vs-built summary diff between two inflated [`Zone`] images.
pub fn diff_zone_images(stock: &Zone, built: &Zone) -> ZoneDiff {
    let mut by_type: BTreeMap<u32, (usize, usize)> = BTreeMap::new();
    for a in &stock.assets {
        by_type.entry(a.asset_type).or_default().0 += 1;
    }
    for a in &built.assets {
        by_type.entry(a.asset_type).or_default().1 += 1;
    }
    ZoneDiff {
        stock_bytes: stock.data.len(),
        built_bytes: built.data.len(),
        stock_assets: stock.assets.len(),
        built_assets: built.assets.len(),
        stock_strings: stock.string_count,
        built_strings: built.string_count,
        by_type,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zone::mapsrc::{Brush, Entity, Side, StaticModel};
    use crate::zone::AssetEntry;

    fn valid_brush() -> Brush {
        let side = |n: [f64; 3], d: f64| Side { normal: n, dist: d, material: "caulk".into() };
        Brush {
            sides: vec![
                side([1.0, 0.0, 0.0], 16.0),
                side([-1.0, 0.0, 0.0], 16.0),
                side([0.0, 1.0, 0.0], 16.0),
                side([0.0, -1.0, 0.0], 16.0),
                side([0.0, 0.0, 1.0], 16.0),
                side([0.0, 0.0, -1.0], 16.0),
            ],
            contents: 1,
            id: 0,
        }
    }

    fn fake_zone(assets: Vec<(u32, Vec<u8>)>, strings: usize) -> Zone {
        let mut data = Vec::new();
        let mut entries = Vec::new();
        for (ty, blob) in assets {
            let start = data.len();
            let extent = blob.len();
            data.extend_from_slice(&blob);
            entries.push(AssetEntry { asset_type: ty, start, extent, reference: 0 });
        }
        Zone {
            version: 0,
            data,
            block_sizes: [0; 8],
            string_count: strings,
            table_offset: 0,
            assets: entries,
        }
    }

    #[test]
    fn clean_map_passes_pre_save_validation() {
        let map = MapSource {
            entities: vec![
                Entity { keys: vec![("classname".into(), "worldspawn".into())] },
                Entity {
                    keys: vec![
                        ("classname".into(), "trigger_multiple".into()),
                        ("model".into(), "*1".into()),
                        ("origin".into(), "10 20 30".into()),
                    ],
                },
            ],
            world: vec![valid_brush()],
            submodels: vec![(1, vec![valid_brush()])],
            models: vec![StaticModel {
                name: "prop_barrel".into(),
                origin: [100.0, 200.0, 0.0],
                axis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                angles: [0.0, 0.0, 0.0],
                scale: 1.0,
            }],
            collision: true,
            ..Default::default()
        };
        let report = validate_map_source(&map);
        assert!(report.is_ok(), "unexpected errors: {:?}", report.issues);
        assert_eq!(report.warnings(), 0);
    }

    #[test]
    fn validator_catches_submodel_bounds_and_static_errors() {
        let map = MapSource {
            entities: vec![
                Entity {
                    keys: vec![
                        ("classname".into(), "trigger_hurt".into()),
                        ("model".into(), "*99".into()),
                        ("origin".into(), "0 0 90000".into()),
                    ],
                },
                Entity { keys: vec![] },
            ],
            models: vec![StaticModel {
                name: "".into(),
                origin: [f64::NAN, 0.0, 0.0],
                axis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                angles: [0.0, 0.0, 0.0],
                scale: 0.0,
            }],
            world: vec![Brush { sides: vec![], contents: 1, id: 0 }],
            ..Default::default()
        };
        let report = validate_map_source(&map);
        assert!(!report.is_ok());
        // missing worldspawn + dangling *99 + empty classname + empty static name + NaN origin + zero scale + <4 sides
        assert!(report.errors() >= 7, "got issues: {:?}", report.issues);
        assert_eq!(report.warnings(), 1);
    }

    #[test]
    fn zone_diff_tracks_bytes_assets_and_types() {
        let stock = fake_zone(vec![(4, vec![0; 10]), (5, vec![0; 20])], 100);
        let built = fake_zone(vec![(4, vec![0; 10]), (4, vec![0; 15]), (19, vec![0; 5])], 102);
        let diff = diff_zone_images(&stock, &built);
        assert_eq!(diff.byte_delta(), 0);
        assert_eq!(diff.asset_delta(), 1);
        assert_eq!(diff.stock_strings, 100);
        assert_eq!(diff.built_strings, 102);
        assert_eq!(diff.changed_types(), vec![(4, 1, 2), (5, 1, 0), (19, 0, 1)]);
    }

    #[test]
    fn codol_backend_validates_corrupt_addon_and_ncs_records() {
        let backend = backend_for(TargetGame::Codol319).expect("codol backend should exist");
        assert!(backend.capabilities().read_zones);
        assert!(backend.capabilities().write_map_edits);
        assert!(backend.capabilities().validate_zone);

        // Truncated type-42 AddonMapEnts + truncated type-44 NetConstStrings
        let z = fake_zone(vec![(addon::TYPE, vec![0; 8]), (ncs::TYPE_NETCONSTSTRINGS, vec![0; 4])], 0);
        let report = backend.validate_zone(&z);
        assert_eq!(report.errors(), 2, "expected addon + ncs errors, got {:?}", report.issues);
    }
}
