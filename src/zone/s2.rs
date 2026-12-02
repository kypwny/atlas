//! Call of Duty: WWII (`s2`) S1-family fastfile reader (unsigned `S1ffu100` and signed `S1ff0100`).
//!
//! Shares the 64-bit S1 container framing (`zlib` / `LZ4` blocks, `S1ffs100` auth block + interleaved
//! `0x4000` hash blocks every `0x800000` bytes) and `XAssetList` layout with [`super::s1`].

use anyhow::Result;
use std::path::Path;

pub const VERSION_S2_MIN: u32 = 68;

pub fn open_bytes(raw: &[u8]) -> Result<super::s1::Zone> {
    super::s1::open_bytes(raw)
}

pub fn open(path: &Path) -> Result<super::s1::Zone> {
    super::s1::open(path)
}
