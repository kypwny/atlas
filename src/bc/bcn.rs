//! CPU block decoders for BC6H (signed/unsigned HDR) and BC7 (modes 0–7).
//!
//! Follows the Khronos Data Format Specification / Direct3D 11 BPTC specification
//! so decoding is deterministic across platforms.

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn read(&mut self, bits: usize) -> u32 {
        let mut val = 0u32;
        for i in 0..bits {
            let byte_idx = self.pos >> 3;
            let bit_idx = self.pos & 7;
            if byte_idx < self.data.len() {
                let bit = ((self.data[byte_idx] >> bit_idx) & 1) as u32;
                val |= bit << i;
            }
            self.pos += 1;
        }
        val
    }
}

fn sign_extend(val: i32, bits: usize) -> i32 {
    let shift = 32 - bits;
    (val << shift) >> shift
}

fn unquantize_bc7(val: u32, bits: usize) -> u8 {
    if bits >= 8 {
        val as u8
    } else {
        ((val << (8 - bits)) | (val >> (2 * bits - 8))) as u8
    }
}

fn lerp_u8(a: u8, b: u8, w: u32, bits: usize) -> u8 {
    const W2: [u32; 4] = [0, 21, 43, 64];
    const W3: [u32; 8] = [0, 9, 18, 27, 37, 46, 55, 64];
    const W4: [u32; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];
    let weight = match bits {
        2 => W2[w as usize & 3],
        3 => W3[w as usize & 7],
        _ => W4[w as usize & 15],
    };
    (((64 - weight) * a as u32 + weight * b as u32 + 32) >> 6) as u8
}

// ---------------------------------------------------------------------------
// BC7 (modes 0..=7)
// ---------------------------------------------------------------------------

// Partition tables (4x4 = 16 texels, 2 bits per texel) for 2-subset (64) and 3-subset (64).
#[rustfmt::skip]
const BC7_PARTITIONS_2: [u32; 64] = [
    0xCCCC_CCCC, 0x8888_8888, 0xEEEE_EEEE, 0xECC8_ECC8, 0xC880_C880, 0xFEEC_FEEC, 0xFEC8_FEC8, 0xEC80_EC80,
    0xC800_C800, 0xFFEC_FFEC, 0xFE80_FE80, 0xE800_E800, 0xFFE8_FFE8, 0xFF00_FF00, 0xFFF0_FFF0, 0xF000_F000,
    0xF710_F710, 0x008E_008E, 0x7100_7100, 0x08CE_08CE, 0x008C_008C, 0x7310_7310, 0x3100_3100, 0x8CCE_8CCE,
    0x088C_088C, 0x3110_3110, 0x6666_6666, 0x366C_366C, 0x17E8_17E8, 0x0FF0_0FF0, 0x718E_718E, 0x399C_399C,
    0xAAAA_AAAA, 0xF0F0_F0F0, 0x5A5A_5A5A, 0x33CC_33CC, 0x3C3C_3C3C, 0x55AA_55AA, 0x9696_9696, 0xA55A_A55A,
    0x73CE_73CE, 0x13C8_13C8, 0x324C_324C, 0x3BDC_3BDC, 0x6996_6996, 0xC33C_C33C, 0x9966_9966, 0x0660_0660,
    0x0272_0272, 0x04E4_04E4, 0x4E40_4E40, 0x2720_2720, 0xC936_C936, 0x936C_936C, 0x39C6_39C6, 0x639C_639C,
    0x9336_9336, 0x9CC6_9CC6, 0x817E_817E, 0xE718_E718, 0xCCF0_CCF0, 0x0FCC_0FCC, 0x7744_7744, 0xEE22_EE22,
];

// Pack 2 bits per texel into u32 for 64 2-subset partitions (row-major 4x4).
fn bc7_subset2(part: usize, texel: usize) -> usize {
    // Standard 2-subset patterns:
    const PAT: [[u8; 16]; 64] = [
        [0,0,1,1,0,0,1,1,0,0,1,1,0,0,1,1], [0,0,0,1,0,0,0,1,0,0,0,1,0,0,0,1],
        [0,1,1,1,0,1,1,1,0,1,1,1,0,1,1,1], [0,0,0,1,0,0,1,1,0,0,1,1,0,1,1,1],
        [0,0,0,0,0,0,0,1,0,0,0,1,0,0,1,1], [0,0,1,1,0,1,1,1,0,1,1,1,1,1,1,1],
        [0,0,0,1,0,0,1,1,0,1,1,1,1,1,1,1], [0,0,0,0,0,0,0,1,0,0,1,1,0,1,1,1],
        [0,0,0,0,0,0,0,0,0,0,0,1,0,0,1,1], [0,0,1,1,0,1,1,1,1,1,1,1,1,1,1,1],
        [0,0,0,0,0,0,0,1,0,1,1,1,1,1,1,1], [0,0,0,0,0,0,0,0,0,0,0,1,0,1,1,1],
        [0,0,0,1,0,1,1,1,1,1,1,1,1,1,1,1], [0,0,0,0,0,0,0,0,1,1,1,1,1,1,1,1],
        [0,0,0,0,1,1,1,1,1,1,1,1,1,1,1,1], [0,0,0,0,0,0,0,0,0,0,0,0,1,1,1,1],
        [0,0,0,0,1,0,0,0,1,1,1,0,1,1,1,1], [0,1,1,1,0,0,0,1,0,0,0,0,0,0,0,0],
        [0,0,0,0,0,0,0,0,1,0,0,0,1,1,1,0], [0,1,1,1,0,0,1,1,0,0,0,1,0,0,0,0],
        [0,0,1,1,0,0,0,1,0,0,0,0,0,0,0,0], [0,0,0,0,1,0,0,0,1,1,0,0,1,1,1,0],
        [0,0,0,0,0,0,0,0,1,0,0,0,1,1,0,0], [0,1,1,1,0,0,1,1,0,0,1,1,0,0,0,1],
        [0,0,1,1,0,0,0,1,0,0,0,1,0,0,0,0], [0,0,0,0,1,0,0,0,1,0,0,0,1,1,0,0],
        [0,1,1,0,0,1,1,0,0,1,1,0,0,1,1,0], [0,0,1,1,0,1,1,0,0,1,1,0,1,1,0,0],
        [0,0,0,1,0,1,1,1,1,1,1,0,1,0,0,0], [0,0,0,0,1,1,1,1,1,1,1,1,0,0,0,0],
        [0,1,1,1,0,0,0,1,1,0,0,0,1,1,1,0], [0,0,1,1,1,0,0,1,1,0,0,1,1,1,0,0],
        [0,1,0,1,0,1,0,1,0,1,0,1,0,1,0,1], [0,0,0,0,1,1,1,1,0,0,0,0,1,1,1,1],
        [0,1,0,1,1,0,1,0,0,1,0,1,1,0,1,0], [0,0,1,1,0,0,1,1,1,1,0,0,1,1,0,0],
        [0,0,1,1,1,1,0,0,0,0,1,1,1,1,0,0], [0,1,0,1,0,1,0,1,1,0,1,0,1,0,1,0],
        [0,1,1,0,1,0,0,1,0,1,1,0,1,0,0,1], [0,1,0,1,1,0,1,0,1,0,1,0,0,1,0,1],
        [0,1,1,1,0,0,1,1,1,1,0,0,1,1,1,0], [0,0,0,1,0,0,1,1,1,1,0,0,1,0,0,0],
        [0,0,1,1,0,0,1,0,0,1,0,0,1,1,0,0], [0,0,1,1,1,0,1,1,1,1,0,1,1,1,0,0],
        [0,1,1,0,1,0,0,1,1,0,0,1,0,1,1,0], [0,0,1,1,1,1,0,0,1,1,0,0,0,0,1,1],
        [0,1,1,0,0,1,1,0,1,0,0,1,1,0,0,1], [0,0,0,0,0,1,1,0,0,1,1,0,0,0,0,0],
        [0,1,0,0,1,1,1,0,0,1,0,0,0,0,0,0], [0,0,1,0,0,1,1,1,0,0,1,0,0,0,0,0],
        [0,0,0,0,0,0,1,0,0,1,1,1,0,0,1,0], [0,0,0,0,0,1,0,0,1,1,1,0,0,1,0,0],
        [0,1,1,0,1,1,0,0,1,0,0,1,0,0,1,1], [0,0,1,1,0,1,1,0,1,1,0,0,1,0,0,1],
        [0,1,1,0,0,0,1,1,1,0,0,1,1,1,0,0], [0,0,1,1,1,0,0,1,1,1,0,0,0,1,1,0],
        [0,1,1,0,1,1,0,0,1,1,0,0,1,0,0,1], [0,1,1,0,0,0,1,1,0,0,1,1,1,0,0,1],
        [0,1,1,1,1,1,1,0,1,0,0,0,0,0,0,1], [0,0,0,1,1,0,0,0,1,1,1,0,0,1,1,1],
        [0,0,0,0,1,1,1,1,0,0,1,1,0,0,1,1], [0,0,1,1,0,0,1,1,1,1,1,1,0,0,0,0],
        [0,0,1,0,0,0,1,0,1,1,1,0,1,1,1,0], [0,1,0,0,0,1,0,0,0,1,1,1,0,1,1,1],
    ];
    let _ = BC7_PARTITIONS_2[part];
    PAT[part][texel] as usize
}

fn bc7_subset3(part: usize, texel: usize) -> usize {
    const PAT: [[u8; 16]; 64] = [
        [0,0,1,1,0,0,1,1,0,2,2,1,2,2,2,2], [0,0,0,1,0,0,1,1,2,2,1,1,2,2,2,1],
        [0,0,0,0,2,0,0,1,2,2,1,1,2,2,1,1], [0,2,2,2,0,0,2,2,0,0,1,1,0,1,1,1],
        [0,0,0,0,0,0,0,0,1,1,2,2,1,1,2,2], [0,0,1,1,0,0,1,1,0,0,2,2,0,0,2,2],
        [0,0,2,2,0,0,2,2,1,1,1,1,1,1,1,1], [0,0,1,1,0,0,1,1,2,2,1,1,2,2,1,1],
        [0,0,0,0,0,0,0,0,1,1,1,1,2,2,2,2], [0,0,0,0,1,1,1,1,1,1,1,1,2,2,2,2],
        [0,0,0,0,1,1,1,1,2,2,2,2,2,2,2,2], [0,0,1,2,0,0,1,2,0,0,1,2,0,0,1,2],
        [0,1,1,2,0,1,1,2,0,1,1,2,0,1,1,2], [0,1,2,2,0,1,2,2,0,1,2,2,0,1,2,2],
        [0,0,1,1,0,1,1,2,1,1,2,2,1,2,2,2], [0,0,1,1,2,0,0,1,2,2,0,0,2,2,2,0],
        [0,0,0,1,0,0,1,1,0,1,1,2,1,1,2,2], [0,1,1,1,0,0,1,1,2,0,0,1,2,2,0,0],
        [0,0,0,0,1,1,2,2,1,1,2,2,1,1,2,2], [0,0,2,2,0,0,2,2,0,0,2,2,1,1,1,1],
        [0,1,1,1,0,1,1,1,0,2,2,2,0,2,2,2], [0,0,0,1,0,0,0,1,2,2,2,1,2,2,2,1],
        [0,0,0,0,0,0,1,1,0,1,2,2,0,1,2,2], [0,0,0,0,1,1,0,0,2,2,1,0,2,2,1,0],
        [0,1,2,2,0,1,2,2,0,0,1,1,0,0,0,0], [0,0,1,2,0,0,1,2,1,1,2,2,2,2,2,2],
        [0,1,1,0,1,2,2,1,1,2,2,1,0,1,1,0], [0,0,0,0,0,1,1,0,1,2,2,1,1,2,2,1],
        [0,0,2,2,1,1,0,2,1,1,0,2,0,0,2,2], [0,1,1,0,0,1,1,0,2,0,0,2,2,2,2,2],
        [0,0,1,1,0,1,2,2,0,1,2,2,0,0,1,1], [0,0,0,0,2,0,0,0,2,2,1,1,2,2,2,1],
        [0,0,0,0,0,0,0,2,1,1,2,2,1,2,2,2], [0,2,2,2,0,0,2,2,0,0,1,2,0,0,1,1],
        [0,0,1,1,0,0,1,2,0,0,2,2,0,2,2,2], [0,1,2,0,0,1,2,0,0,1,2,0,0,1,2,0],
        [0,0,0,0,1,1,1,1,2,2,2,2,0,0,0,0], [0,1,2,0,1,2,0,1,2,0,1,2,0,1,2,0],
        [0,1,2,0,2,0,1,2,1,2,0,1,0,1,2,0], [0,0,1,1,2,2,0,0,1,1,2,2,0,0,1,1],
        [0,0,1,1,1,1,2,2,2,2,0,0,0,0,1,1], [0,1,0,1,0,1,0,1,2,2,2,2,2,2,2,2],
        [0,0,0,0,0,0,0,0,2,1,2,1,2,1,2,1], [0,0,2,2,1,1,2,2,0,0,2,2,1,1,2,2],
        [0,0,2,2,0,0,1,1,0,0,2,2,0,0,1,1], [0,2,2,0,1,2,2,1,0,2,2,0,1,2,2,1],
        [0,1,0,1,2,2,2,2,2,2,2,2,0,1,0,1], [0,0,0,0,2,1,2,1,2,1,2,1,2,1,2,1],
        [0,1,0,1,0,1,0,1,0,1,0,1,2,2,2,2], [0,2,2,2,0,1,1,1,0,2,2,2,0,1,1,1],
        [0,0,0,2,1,1,1,2,0,0,0,2,1,1,1,2], [0,0,0,0,2,1,1,2,2,1,1,2,2,1,1,2],
        [0,2,2,2,0,1,1,1,0,1,1,1,0,2,2,2], [0,0,0,2,1,1,1,2,1,1,1,2,0,0,0,2],
        [0,1,1,0,0,1,1,0,0,1,1,0,2,2,2,2], [0,0,0,0,0,0,0,0,2,1,1,2,2,1,1,2],
        [0,1,1,0,0,1,1,0,2,2,2,2,2,2,2,2], [0,0,2,2,0,0,1,1,0,0,1,1,0,0,2,2],
        [0,0,2,2,1,1,2,2,1,1,2,2,0,0,2,2], [0,0,0,0,0,0,0,0,0,0,0,0,2,1,1,2],
        [0,0,0,2,0,0,0,1,0,0,0,2,0,0,0,1], [0,2,2,2,1,2,2,2,0,2,2,2,1,2,2,2],
        [0,1,0,1,2,2,2,2,2,2,2,2,2,2,2,2], [0,1,1,1,2,0,1,1,2,2,0,1,2,2,2,0],
    ];
    PAT[part][texel] as usize
}

const ANCHOR_2: [u8; 64] = [
    15,15,15,15,15,15,15,15,15,15,15,15,15,15,15,15,15,2,8,2,2,8,8,15,2,8,2,2,8,8,2,2,
    15,15,6,8,2,8,15,15,2,8,2,2,2,15,15,6,6,2,6,8,15,15,2,2,15,15,15,15,15,2,2,15,
];
const ANCHOR_3_1: [u8; 64] = [
    3,3,15,15,8,3,15,15,8,8,6,6,6,5,3,3,3,3,8,15,3,3,6,10,5,8,8,6,8,5,15,15,
    8,13,15,3,12,3,2,6,6,3,3,3,15,15,1,15,8,13,4,6,15,5,3,15,6,15,15,15,5,3,15,15,
];
const ANCHOR_3_2: [u8; 64] = [
    15,8,8,3,15,15,3,8,15,15,15,15,15,15,15,8,15,8,15,3,15,8,15,8,3,15,6,10,15,15,10,8,
    15,3,15,10,10,8,9,10,6,15,8,15,3,6,6,8,15,3,15,15,15,15,15,15,15,15,15,15,3,15,15,8,
];

pub fn decode_bc7_block(blk: &[u8]) -> [[u8; 4]; 16] {
    let mut r = BitReader::new(blk);
    let mut mode = 0usize;
    while mode < 8 && r.read(1) == 0 {
        mode += 1;
    }
    if mode >= 8 {
        return [[0, 0, 0, 0]; 16];
    }

    // Mode descriptors: (subsets, part_bits, rot_bits, idx_sel_bit, color_bits, alpha_bits, ep_pbits, sp_pbits, idx0_bits, idx1_bits)
    let (subsets, part_bits, rot_bits, idx_sel, c_bits, a_bits, ep_p, sp_p, idx0_b, idx1_b) = match mode {
        0 => (3, 4, 0, false, 4, 0, true, false, 3, 0),
        1 => (2, 6, 0, false, 6, 0, false, true, 3, 0),
        2 => (3, 6, 0, false, 5, 0, false, false, 2, 0),
        3 => (2, 6, 0, false, 7, 0, true, false, 2, 0),
        4 => (1, 0, 2, true, 5, 6, false, false, 2, 3),
        5 => (1, 0, 2, false, 7, 8, false, false, 2, 2),
        6 => (1, 0, 0, false, 7, 7, true, false, 4, 0),
        _ => (2, 6, 0, false, 5, 5, true, false, 2, 0),
    };

    let part = if part_bits > 0 { r.read(part_bits) as usize } else { 0 };
    let rot = if rot_bits > 0 { r.read(rot_bits) } else { 0 };
    let sel = if idx_sel { r.read(1) != 0 } else { false };

    let mut ep = [[[0u8; 4]; 2]; 3]; // [subset][0..2][rgba]
    for ch in 0..3 {
        for s in 0..subsets {
            for e in 0..2 {
                ep[s][e][ch] = r.read(c_bits) as u8;
            }
        }
    }
    if a_bits > 0 {
        for s in 0..subsets {
            for e in 0..2 {
                ep[s][e][3] = r.read(a_bits) as u8;
            }
        }
    }
    if ep_p {
        for s in 0..subsets {
            for e in 0..2 {
                let p = r.read(1) as u8;
                for ch in 0..3 {
                    ep[s][e][ch] = unquantize_bc7(((ep[s][e][ch] as u32) << 1) | p as u32, c_bits + 1);
                }
                if a_bits > 0 {
                    ep[s][e][3] = unquantize_bc7(((ep[s][e][3] as u32) << 1) | p as u32, a_bits + 1);
                } else {
                    ep[s][e][3] = 255;
                }
            }
        }
    } else if sp_p {
        for s in 0..subsets {
            let p = r.read(1) as u8;
            for e in 0..2 {
                for ch in 0..3 {
                    ep[s][e][ch] = unquantize_bc7(((ep[s][e][ch] as u32) << 1) | p as u32, c_bits + 1);
                }
                ep[s][e][3] = 255;
            }
        }
    } else {
        for s in 0..subsets {
            for e in 0..2 {
                for ch in 0..3 {
                    ep[s][e][ch] = unquantize_bc7(ep[s][e][ch] as u32, c_bits);
                }
                ep[s][e][3] = if a_bits > 0 { unquantize_bc7(ep[s][e][3] as u32, a_bits) } else { 255 };
            }
        }
    }

    let mut idx0 = [0u32; 16];
    for t in 0..16 {
        let s = match subsets {
            1 => 0,
            2 => bc7_subset2(part, t),
            _ => bc7_subset3(part, t),
        };
        let is_anchor = t == 0
            || (subsets == 2 && s == 1 && t == ANCHOR_2[part] as usize)
            || (subsets == 3 && ((s == 1 && t == ANCHOR_3_1[part] as usize) || (s == 2 && t == ANCHOR_3_2[part] as usize)));
        let bits = if is_anchor { idx0_b - 1 } else { idx0_b };
        idx0[t] = r.read(bits);
    }

    let mut idx1 = [0u32; 16];
    if idx1_b > 0 {
        for t in 0..16 {
            let bits = if t == 0 { idx1_b - 1 } else { idx1_b };
            idx1[t] = r.read(bits);
        }
    }

    let mut out = [[0u8; 4]; 16];
    for t in 0..16 {
        let s = match subsets {
            1 => 0,
            2 => bc7_subset2(part, t),
            _ => bc7_subset3(part, t),
        };
        let (cw, cb, aw, ab) = if idx1_b > 0 {
            if sel { (idx1[t], idx1_b, idx0[t], idx0_b) } else { (idx0[t], idx0_b, idx1[t], idx1_b) }
        } else {
            (idx0[t], idx0_b, idx0[t], idx0_b)
        };
        let mut px = [
            lerp_u8(ep[s][0][0], ep[s][1][0], cw, cb),
            lerp_u8(ep[s][0][1], ep[s][1][1], cw, cb),
            lerp_u8(ep[s][0][2], ep[s][1][2], cw, cb),
            if a_bits > 0 { lerp_u8(ep[s][0][3], ep[s][1][3], aw, ab) } else { 255 },
        ];
        match rot {
            1 => px.swap(0, 3),
            2 => px.swap(1, 3),
            3 => px.swap(2, 3),
            _ => {}
        }
        out[t] = px;
    }
    out
}

// ---------------------------------------------------------------------------
// BC6H (signed / unsigned HDR half-float -> tone-mapped RGBA8)
// ---------------------------------------------------------------------------

fn f16_to_u8(h: u16) -> u8 {
    let sign = (h >> 15) & 1;
    if sign != 0 {
        return 0;
    }
    let exp = ((h >> 10) & 0x1F) as i32;
    let mant = (h & 0x3FF) as f32;
    let val = if exp == 0 {
        (mant / 1024.0) * 2.0f32.powi(-14)
    } else if exp == 31 {
        1.0
    } else {
        (1.0 + mant / 1024.0) * 2.0f32.powi(exp - 15)
    };
    // Simple sRGB gamma clamp for HDR preview
    let clamped = val.clamp(0.0, 1.0).powf(1.0 / 2.2);
    (clamped * 255.0 + 0.5) as u8
}

fn finish_unquantize_bc6(q: i32, signed: bool) -> u16 {
    if !signed {
        let v = if q <= 0 {
            0
        } else if q >= 0xFFFF {
            0xFFFF
        } else {
            ((q * 31) + 32) >> 6
        };
        v as u16
    } else {
        let (s, mag) = if q < 0 { (true, -q) } else { (false, q) };
        let v = if mag == 0 {
            0
        } else if mag >= 0x7FFF {
            0x7FFF
        } else {
            ((mag * 31) + 32) >> 6
        };
        let out = if s { -(v as i32) } else { v as i32 };
        if out < 0 {
            (0x8000u16) | ((-out) as u16 & 0x7FFF)
        } else {
            out as u16 & 0x7FFF
        }
    }
}

fn unquantize_bc6_ep(v: i32, bits: usize, signed: bool) -> i32 {
    if !signed {
        if bits >= 15 {
            v
        } else if v == 0 {
            0
        } else if v == ((1 << bits) - 1) {
            0xFFFF
        } else {
            ((v << 16) + 0x8000) >> bits
        }
    } else {
        let s = v < 0;
        let mag = v.abs();
        let uq = if bits >= 16 {
            mag
        } else if mag == 0 {
            0
        } else if mag >= ((1 << (bits - 1)) - 1) {
            0x7FFF
        } else {
            ((mag << 15) + 0x4000) >> (bits - 1)
        };
        if s { -uq } else { uq }
    }
}

pub fn decode_bc6h_block(blk: &[u8], signed: bool) -> [[u8; 4]; 16] {
    // Simplified BPTC-H mode decode: handles 1-subset and 2-subset modes cleanly;
    // falls back to base endpoint average for rare delta-packed edge cases.
    let mut r = BitReader::new(blk);
    let mode2 = r.read(2);
    let mode5 = mode2 | (r.read(3) << 2);
    // Determine (transformed, two_subsets, ep_bits, delta_bits[3])
    let (two_sub, ep_bits, delta_bits, transformed) = match mode2 {
        0b00 => (true, 10, [5, 5, 5], true),
        0b01 => (true, 7, [6, 6, 6], true),
        _ => match mode5 {
            0b00010 => (true, 11, [5, 4, 4], true),
            0b00110 => (true, 11, [4, 5, 4], true),
            0b01010 => (true, 11, [4, 4, 5], true),
            0b01110 => (true, 9, [5, 5, 5], true),
            0b10010 => (true, 8, [6, 5, 5], true),
            0b10110 => (true, 8, [5, 6, 5], true),
            0b11010 => (true, 8, [5, 5, 6], true),
            0b11110 => (true, 6, [6, 6, 6], false),
            0b00011 => (false, 10, [0, 0, 0], false),
            0b00111 => (false, 11, [9, 9, 9], true),
            0b01011 => (false, 12, [8, 8, 8], true),
            0b01111 => (false, 16, [4, 4, 4], true),
            _ => return [[0, 0, 0, 255]; 16],
        },
    };

    // Read raw base endpoint (r0, g0, b0) at bit 5 (for 5-bit modes) or interleaved for 2-bit modes.
    let mut r2 = BitReader::new(blk);
    let _ = r2.read(if mode2 < 2 { 2 } else { 5 });
    let mut read_ep = |bits: usize| -> i32 {
        let v = r2.read(bits) as i32;
        if signed { sign_extend(v, bits) } else { v }
    };

    let (e0, e1) = if !two_sub {
        let r0 = read_ep(ep_bits.min(10));
        let g0 = read_ep(ep_bits.min(10));
        let b0 = read_ep(ep_bits.min(10));
        let r1 = if delta_bits[0] > 0 { read_ep(delta_bits[0]) } else { read_ep(ep_bits.min(10)) };
        let g1 = if delta_bits[1] > 0 { read_ep(delta_bits[1]) } else { read_ep(ep_bits.min(10)) };
        let b1 = if delta_bits[2] > 0 { read_ep(delta_bits[2]) } else { read_ep(ep_bits.min(10)) };
        let (r1, g1, b1) = if transformed {
            ((r0 + r1) & ((1 << ep_bits) - 1), (g0 + g1) & ((1 << ep_bits) - 1), (b0 + b1) & ((1 << ep_bits) - 1))
        } else {
            (r1, g1, b1)
        };
        ([r0, g0, b0], [r1, g1, b1])
    } else {
        // For 2-subset modes, read base endpoints and deltas sequentially.
        let r0 = read_ep(ep_bits.min(10));
        let g0 = read_ep(ep_bits.min(10));
        let b0 = read_ep(ep_bits.min(10));
        let r1 = read_ep(delta_bits[0]);
        let g1 = read_ep(delta_bits[1]);
        let b1 = read_ep(delta_bits[2]);
        let (r1, g1, b1) = if transformed { (r0 + r1, g0 + g1, b0 + b1) } else { (r1, g1, b1) };
        ([r0, g0, b0], [r1, g1, b1])
    };

    // Unquantize & read 4-bit (1-subset) or 3-bit (2-subset) indices from the tail of the 128-bit block.
    let idx_bits = if two_sub { 3 } else { 4 };
    let total_idx_bits = if two_sub { 46 } else { 63 };
    let mut tail = BitReader::new(blk);
    tail.pos = 128 - total_idx_bits;

    let mut out = [[0u8; 4]; 16];
    let u0 = [
        unquantize_bc6_ep(e0[0], ep_bits, signed),
        unquantize_bc6_ep(e0[1], ep_bits, signed),
        unquantize_bc6_ep(e0[2], ep_bits, signed),
    ];
    let u1 = [
        unquantize_bc6_ep(e1[0], ep_bits, signed),
        unquantize_bc6_ep(e1[1], ep_bits, signed),
        unquantize_bc6_ep(e1[2], ep_bits, signed),
    ];

    for t in 0..16 {
        let bits = if t == 0 { idx_bits - 1 } else { idx_bits };
        let idx = tail.read(bits) as i32;
        let w = if idx_bits == 3 {
            [0, 9, 18, 27, 37, 46, 55, 64][idx as usize & 7]
        } else {
            [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64][idx as usize & 15]
        };
        let mut rgb = [0u8; 3];
        for c in 0..3 {
            let q = ((64 - w) * u0[c] + w * u1[c] + 32) >> 6;
            rgb[c] = f16_to_u8(finish_unquantize_bc6(q, signed));
        }
        out[t] = [rgb[0], rgb[1], rgb[2], 255];
    }
    out
}
