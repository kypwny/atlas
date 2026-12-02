//! Treyarch non-hash-list fastfile container readers: World at War (`t4`, v387),
//! Black Ops 1 (`t5`, PC v473 / alt v453), and Black Ops III (`t7`, v593) unencrypted/mod zones.

use anyhow::{Context, Result, bail};
use flate2::read::ZlibDecoder;
use std::io::Read;
use std::path::Path;

pub const VERSION_T4: u32 = 387;
/// Retail PC Black Ops 1 (`IWffu100` v473, unencrypted zlib).
pub const VERSION_T5_PC: u32 = 473;
/// Alternate/console Black Ops 1 build (`v453`).
pub const VERSION_T5: u32 = 453;
pub const VERSION_T7: u32 = 593;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreyarchTitle {
    T4Waw,
    T5Bo1,
    T7Bo3,
}

#[derive(Debug)]
pub struct Zone {
    pub title: TreyarchTitle,
    pub version: u32,
    pub image: Vec<u8>,
}

/// Opens an unencrypted World at War (`IWffu100` v387), Black Ops 1 (`TAffu100` / `IWffu100` v453),
/// or Black Ops III (`TAff0100` / `TAffu100` v593 unencrypted mod zone) fastfile.
pub fn open_bytes(raw: &[u8]) -> Result<Zone> {
    if raw.len() < 16 {
        bail!("too short for a Treyarch fastfile ({} bytes)", raw.len());
    }
    let magic = &raw[..8];
    let version = u32::from_le_bytes(raw[8..12].try_into().unwrap());
    let (title, body_off) = match (magic, version) {
        (b"IWffu100" | b"TAffu100", VERSION_T4) => (TreyarchTitle::T4Waw, 12usize),
        (b"IWff0100", VERSION_T4) => {
            // Signed WaW fastfile: 0x15-byte header or 12-byte + auth block; scan first zlib header
            let off = raw.windows(2).position(|w| w == [0x78, 0xda] || w == [0x78, 0x9c] || w == [0x78, 0x01])
                .context("signed T4 fastfile has no cleartext zlib stream")?;
            (TreyarchTitle::T4Waw, off)
        }
        (b"TAffu100" | b"IWffu100", VERSION_T5_PC | VERSION_T5) => (TreyarchTitle::T5Bo1, 12usize),
        (b"TAff0100", VERSION_T5_PC | VERSION_T5) => {
            bail!("encrypted retail Black Ops 1 (TAff0100 v{version}) fastfile cannot be decrypted offline without keys");
        }
        (b"TAffu100", VERSION_T7) => (TreyarchTitle::T7Bo3, 12usize),
        (b"TAff0100", VERSION_T7) => {
            bail!("encrypted retail Black Ops III (TAff0100 v593) fastfile cannot be decrypted offline without keys");
        }
        _ => bail!("not a T4/T5/T7 fastfile ({:?} v{version})", String::from_utf8_lossy(magic)),
    };

    let mut image = Vec::new();
    ZlibDecoder::new(&raw[body_off..]).read_to_end(&mut image).context("inflating Treyarch zone")?;
    Ok(Zone { title, version, image })
}

pub fn open(path: &Path) -> Result<Zone> {
    let raw = std::fs::read(path).with_context(|| path.display().to_string())?;
    open_bytes(&raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    #[test]
    fn opens_unsigned_t4_and_refuses_encrypted_t5_t7() {
        let mut raw = b"IWffu100".to_vec();
        raw.extend_from_slice(&VERSION_T4.to_le_bytes());
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(b"waw zone image payload").unwrap();
        raw.extend_from_slice(&enc.finish().unwrap());

        let z = open_bytes(&raw).unwrap();
        assert_eq!(z.title, TreyarchTitle::T4Waw);
        assert_eq!(z.image, b"waw zone image payload");

        let mut enc_t7 = b"TAff0100".to_vec();
        enc_t7.extend_from_slice(&VERSION_T7.to_le_bytes());
        enc_t7.extend_from_slice(&[0u8; 32]);
        assert!(open_bytes(&enc_t7).unwrap_err().to_string().contains("encrypted"));
    }
}
