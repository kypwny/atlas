//! Loading an image by name as a GPU-ready mip chain.

use crate::iwi;
use crate::source::Catalog;
use anyhow::{Context, Result, bail};

#[derive(Clone, Debug)]
pub struct MipLevel {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA8.
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct TexImage {
    /// Level 0 is the largest.
    pub mips: Vec<MipLevel>,
    pub clamp_u: bool,
    pub clamp_v: bool,
}

/// Decodes raw `.iwi` file bytes into a GPU-ready [`TexImage`] mip chain.
pub fn decode_iwi_bytes(name: &str, data: &[u8]) -> Result<TexImage> {
    let header = iwi::Header::parse(data).with_context(|| format!("{name}: bad IWI header"))?;
    if header.map_type() != iwi::MapType::Tex2D && header.map_type() != iwi::MapType::Cube {
        bail!("{name}: unsupported texture type");
    }
    let levels = iwi::decode_all_levels(data, &header)?;
    let mut mips = Vec::with_capacity(levels.len());
    for l in levels {
        if let Some(rgba) = l.faces.into_iter().next() {
            mips.push(MipLevel { width: l.width, height: l.height, rgba });
        }
    }
    Ok(TexImage { mips, clamp_u: header.flags & 0x10 != 0, clamp_v: header.flags & 0x20 != 0 })
}

/// Decodes the named image (case-insensitive) from the catalogue. When the
/// name exists in several sources (for example `main` and `hires`), the
/// largest version is used.
pub fn load_image(catalog: &Catalog, name: &str) -> Result<TexImage> {
    // A leading comma marks a name defined in another zone; the image itself is stored without it.
    let key = name.strip_prefix(',').unwrap_or(name).to_ascii_lowercase();
    let i = catalog.entries.binary_search_by(|e| e.name.as_str().cmp(key.as_str())).map_err(|_| anyhow::anyhow!("image {name:?} is not installed"))?;
    let entry = &catalog.entries[i];
    let variant = entry
        .variants
        .iter()
        .filter(|v| v.header.is_some())
        .max_by_key(|v| {
            let h = v.header.as_ref().unwrap();
            h.width as u64 * h.height as u64
        })
        .with_context(|| format!("{name}: no readable version"))?;
    let data = catalog.providers[variant.provider].read(&variant.key)?;
    decode_iwi_bytes(name, &data)
}

/// Decodes `name` from `catalog` when present, falling back to an O(1) direct lookup in `ifs`
/// so CoDOL 3.19 3D viewports never wait on an 80,000-entry IIPS header scan.
pub fn load_image_or_ifs(
    catalog: Option<&Catalog>,
    ifs: Option<&crate::ifs::IfsStore>,
    name: &str,
) -> Result<TexImage> {
    if let Some(cat) = catalog
        && let Ok(img) = load_image(cat, name)
    {
        return Ok(img);
    }
    if let Some(store) = ifs
        && let Ok(img) = store.tex_image(name)
    {
        return Ok(img);
    }
    if let Some(cat) = catalog {
        load_image(cat, name)
    } else if let Some(store) = ifs {
        store.tex_image(name)
    } else {
        bail!("image {name:?} is not installed")
    }
}
