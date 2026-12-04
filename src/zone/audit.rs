//! Replays every zone of an installation and reports the first asset that does not read, by zone, type and extent. This is
//! the parity audit against the reference walker: every asset must end at its directory extent and the walk must finish at the
//! end of the image, so a zone that reads today cannot silently start failing after a loader change.

use super::replay::Replay;
use super::{fastfile::ArchiveKey, export, Zone};
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What the audit found for one asset type.
#[derive(Debug, Default, Clone)]
pub struct TypeAudit {
    /// Assets of this type seen in zones that were walked.
    pub assets: usize,
    /// Zones whose walk stopped at an asset of this type.
    pub failed: usize,
    /// Failure message -> how many zones stopped with it.
    pub errors: BTreeMap<String, usize>,
}

/// The result of walking every zone.
#[derive(Debug, Default)]
pub struct Audit {
    pub zones: usize,
    pub failed_zones: usize,
    pub by_type: BTreeMap<u32, TypeAudit>,
    /// One line per zone whose walk stopped: `zone: asset N type T extent E: reason at POS`.
    pub failures: Vec<String>,
}

impl Audit {
    /// Walks every zone file given. Zone-level open failures are counted as failed zones and reported too.
    pub fn run(files: &[PathBuf], key: &ArchiveKey) -> Audit {
        let mut out = Audit::default();
        for path in files {
            if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ff")) {
                continue;
            }
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let zone = match Zone::open(path, key) {
                Ok(z) => z,
                Err(e) => {
                    out.failed_zones += 1;
                    out.failures.push(format!("{name}: open failed: {e:#}"));
                    continue;
                }
            };
            out.zones += 1;
            let mut r = match Replay::new(&zone) {
                Ok(r) => r,
                Err(f) => {
                    out.failed_zones += 1;
                    out.failures.push(format!("{name}: prefix fails: {} at {:#x}", f.what, f.at));
                    continue;
                }
            };
            let mut failed = false;
            for (i, a) in zone.assets.iter().enumerate() {
                let stat = out.by_type.entry(a.asset_type).or_default();
                stat.assets += 1;
                if failed {
                    continue;
                }
                if let Err(f) = r.replay_asset(&zone, i) {
                    failed = true;
                    stat.failed += 1;
                    *stat.errors.entry(f.what.to_string()).or_default() += 1;
                    out.failures.push(format!("{name}: asset {i} type {} extent {}: {} at {:#x}", a.asset_type, a.extent, f.what, f.at));
                }
            }
            if failed || r.source_position() != zone.data.len() {
                out.failed_zones += 1;
                if !failed {
                    out.failures.push(format!("{name}: walk ended at {:#x}, image is {:#x} bytes", r.source_position(), zone.data.len()));
                }
            }
        }
        out
    }
}

/// `atlas --zoneaudit GAME_FOLDER`: walks every zone `zone_files` finds and prints the failures and the per-type table.
pub fn run_cli(args: &[String]) -> Result<()> {
    let root = Path::new(args.first().context("game folder")?);
    let key = export::find_key(root)?;
    let files = export::zone_files(root);
    let total = files.len();
    let audit = Audit::run(&files, &key);
    for line in &audit.failures {
        println!("{line}");
    }
    println!("zones: {} of {total} files, {} failed", audit.zones, audit.failed_zones);
    println!("type  assets  failed  errors");
    for (ty, t) in &audit.by_type {
        println!("{ty:>4} {:>7} {:>7}  {:?}", t.assets, t.failed, t.errors);
    }
    Ok(())
}
