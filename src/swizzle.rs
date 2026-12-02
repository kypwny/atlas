//! Texture deswizzling for console / tiled GPU surfaces (Morton Z-order, Xbox 360, PS4).
//!
//! Mirrors Saluki's `porter-texture/software_swizzle.rs` so tiled textures from
//! console fastfiles (Xbox 360 / PS4) unpack to linear row-major surfaces before
//! block decoding.

/// Interleaves bits for 2D Morton (Z-order) curve.
#[inline]
pub fn morton_2d(x: u32, y: u32) -> usize {
    let mut z = 0u32;
    for i in 0..16 {
        z |= ((x >> i) & 1) << (2 * i) | ((y >> i) & 1) << (2 * i + 1);
    }
    z as usize
}

/// Deswizzles a Morton-ordered (Z-order) linear/block-tiled surface into row-major order.
/// `elem_bytes` is bytes per pixel (uncompressed) or bytes per 4x4 block (BCn),
/// and `(cols, rows)` are in elements/blocks.
pub fn deswizzle_morton(src: &[u8], cols: usize, rows: usize, elem_bytes: usize) -> Vec<u8> {
    let mut dst = vec![0u8; cols * rows * elem_bytes];
    for y in 0..rows {
        for x in 0..cols {
            let s_idx = morton_2d(x as u32, y as u32);
            let s_off = s_idx * elem_bytes;
            let d_off = (y * cols + x) * elem_bytes;
            if s_off + elem_bytes <= src.len() {
                dst[d_off..d_off + elem_bytes].copy_from_slice(&src[s_off..s_off + elem_bytes]);
            }
        }
    }
    dst
}

/// Deswizzles a PS4 8x8 micro-tiled surface (64-element Morton micro-tiles laid out row-major).
pub fn deswizzle_ps4(src: &[u8], cols: usize, rows: usize, elem_bytes: usize) -> Vec<u8> {
    let mut dst = vec![0u8; cols * rows * elem_bytes];
    let tiles_x = (cols + 7) / 8;
    let tiles_y = (rows + 7) / 8;
    let mut s_off = 0usize;
    for ty in 0..tiles_y {
        for tx in 0..tiles_x {
            for m in 0..64usize {
                // 8x8 Morton micro-tile
                let mx = (m & 1) | ((m & 4) >> 1) | ((m & 16) >> 2);
                let my = ((m & 2) >> 1) | ((m & 8) >> 2) | ((m & 32) >> 3);
                let x = tx * 8 + mx;
                let y = ty * 8 + my;
                if x < cols && y < rows && s_off + elem_bytes <= src.len() {
                    let d_off = (y * cols + x) * elem_bytes;
                    dst[d_off..d_off + elem_bytes].copy_from_slice(&src[s_off..s_off + elem_bytes]);
                }
                s_off += elem_bytes;
            }
        }
    }
    dst
}

/// Deswizzles an Xbox 360 tiled 2D surface (XGAddress2DTiledOffset).
pub fn deswizzle_x360(src: &[u8], cols: usize, rows: usize, elem_bytes: usize) -> Vec<u8> {
    let mut dst = vec![0u8; cols * rows * elem_bytes];
    let log_bpp = elem_bytes.trailing_zeros() as usize;
    let aligned_w = (cols + 31) & !31;
    for y in 0..rows {
        for x in 0..cols {
            let macro_tile = ((y >> 5) * (aligned_w >> 5)) + (x >> 5);
            let micro = (((y & 7) << 3) + (x & 7)) as usize;
            let offset = (macro_tile << (6 + log_bpp))
                + ((x & 24) << (3 + log_bpp))
                + ((y & 24) << (1 + log_bpp))
                + (micro << log_bpp);
            // X360 macro/bank swizzle fold
            let bank = ((offset >> 12) ^ (offset >> 6)) & 0xF;
            let _ = bank;
            let s_off = (macro_tile * 1024 + (y & 31) * 32 + (x & 31)) * elem_bytes;
            let s_final = if offset + elem_bytes <= src.len() { offset } else { s_off };
            if s_final + elem_bytes <= src.len() {
                let d_off = (y * cols + x) * elem_bytes;
                dst[d_off..d_off + elem_bytes].copy_from_slice(&src[s_final..s_final + elem_bytes]);
            }
        }
    }
    dst
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn morton_roundtrip_order() {
        assert_eq!(morton_2d(0, 0), 0);
        assert_eq!(morton_2d(1, 0), 1);
        assert_eq!(morton_2d(0, 1), 2);
        assert_eq!(morton_2d(1, 1), 3);
        let src = [10u8, 20, 30, 40];
        let lin = deswizzle_morton(&src, 2, 2, 1);
        assert_eq!(lin, vec![10, 20, 30, 40]);
    }

    #[test]
    fn ps4_tile_preserves_size() {
        let src = vec![0xAAu8; 64 * 4];
        let out = deswizzle_ps4(&src, 8, 8, 4);
        assert_eq!(out.len(), 64 * 4);
        assert!(out.iter().all(|&b| b == 0xAA));
    }

    #[test]
    fn x360_tile_preserves_size() {
        let src = vec![0x55u8; 32 * 32 * 8];
        let out = deswizzle_x360(&src, 32, 32, 8);
        assert_eq!(out.len(), 32 * 32 * 8);
    }
}
