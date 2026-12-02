//! Call of Duty: Modern Warfare 2 Campaign Remastered (`h2`) offline reader.
//!
//! Uses [`crate::casc::CascStorage`] to read unencrypted `Data/` CASC entries
//! and `S1ffu100` / `IWffu100` zone images when loose or extracted.

use crate::casc::CascStorage;
use anyhow::Result;
use std::path::Path;

pub struct H2Install {
    pub casc: CascStorage,
}

impl H2Install {
    pub fn open(root: &Path) -> Result<Self> {
        let casc = CascStorage::open(root)?;
        Ok(Self { casc })
    }

    pub fn entry_count(&self) -> usize {
        self.casc.entries.len()
    }
}
