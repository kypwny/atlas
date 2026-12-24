//! Unified rig, skeleton signature, bone compatibility scoring, and viewhands attachment engine.
//!
//! Shared across Weapons, Animations, Models, and headless CLI tools so compatibility matching
//! runs in `O(n + m)` over sorted bone hashes instead of repeated lowercase string allocations.

/// Bitflags for well-known weapon/viewmodel bones present on a skeleton.
pub const FLAG_TAG_WEAPON: u16 = 1 << 0;
pub const FLAG_TAG_WEAPON_RIGHT: u16 = 1 << 1;
pub const FLAG_J_GUN: u16 = 1 << 2;
pub const FLAG_TAG_WEAPON_LEFT: u16 = 1 << 3;
pub const FLAG_TAG_ADS: u16 = 1 << 4;
pub const FLAG_TAG_OPTIC: u16 = 1 << 5;
pub const FLAG_TAG_FLASH: u16 = 1 << 6;
pub const FLAG_TAG_BRASS: u16 = 1 << 7;
pub const FLAG_TAG_CLIP: u16 = 1 << 8;

/// Case-insensitive FNV-1a 64-bit hash used for bone-name matching and skeleton signatures.
#[must_use]
pub fn bone_hash(name: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in name.bytes() {
        h ^= u64::from(b.to_ascii_lowercase());
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Precomputed compact signature of a model skeleton or animation bone-track set.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkeletonSig {
    pub bone_count: u16,
    pub combined_hash: u64,
    pub role_flags: u16,
    /// Sorted, deduplicated lowercase FNV-1a bone hashes for `O(n + m)` intersection.
    pub sorted_hashes: Vec<u64>,
}

impl SkeletonSig {
    /// Builds a [`SkeletonSig`] from bone or track names.
    #[must_use]
    pub fn from_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        let mut hashes = Vec::new();
        let mut flags = 0u16;
        for name in names {
            hashes.push(bone_hash(name));
            let n = name.to_ascii_lowercase();
            if n == "tag_weapon" {
                flags |= FLAG_TAG_WEAPON;
            } else if n == "tag_weapon_right" {
                flags |= FLAG_TAG_WEAPON_RIGHT;
            } else if n == "j_gun" {
                flags |= FLAG_J_GUN;
            } else if n == "tag_weapon_left" {
                flags |= FLAG_TAG_WEAPON_LEFT;
            } else if n == "tag_ads" {
                flags |= FLAG_TAG_ADS;
            } else if n.contains("optic") || n.contains("scope") || n.contains("red_dot") || n.contains("iron") {
                flags |= FLAG_TAG_OPTIC;
            } else if n.contains("flash") || n.contains("muzzle") {
                flags |= FLAG_TAG_FLASH;
            } else if n.contains("brass") || n.contains("eject") {
                flags |= FLAG_TAG_BRASS;
            } else if n.contains("clip") || n.contains("mag") {
                flags |= FLAG_TAG_CLIP;
            }
        }
        hashes.sort_unstable();
        hashes.dedup();
        let mut combined = 0xcbf2_9ce4_8422_2325u64;
        for &bh in &hashes {
            combined ^= bh;
            combined = combined.wrapping_mul(0x0100_0000_01b3);
        }
        Self {
            bone_count: hashes.len().min(u16::MAX as usize) as u16,
            combined_hash: combined,
            role_flags: flags,
            sorted_hashes: hashes,
        }
    }

    /// Returns `(matched, total)` where `total` is `self.sorted_hashes.len()`.
    #[must_use]
    pub fn match_against(&self, other: &Self) -> (usize, usize) {
        let (mut i, mut j, mut matched) = (0usize, 0usize, 0usize);
        while let (Some(&a), Some(&b)) = (self.sorted_hashes.get(i), other.sorted_hashes.get(j)) {
            match a.cmp(&b) {
                std::cmp::Ordering::Less => i += 1,
                std::cmp::Ordering::Greater => j += 1,
                std::cmp::Ordering::Equal => {
                    matched += 1;
                    i += 1;
                    j += 1;
                }
            }
        }
        (matched, self.sorted_hashes.len())
    }
}

/// How a weapon viewmodel is attached to the selected viewhands skeleton.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttachMode {
    WeaponOnly,
    SharedRig(usize, usize),
    MountedBone {
        tag: String,
        hand_idx: usize,
        weapon_idx: usize,
    },
    RootFallback,
}

impl AttachMode {
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::WeaponOnly => "Weapon only (no viewhands)".to_string(),
            Self::SharedRig(m, t) => format!("Shared rig ({m}/{t} bones)"),
            Self::MountedBone { tag, .. } => format!("Attached @ {tag}"),
            Self::RootFallback => "Root offset fallback".to_string(),
        }
    }
}

/// True when a model name looks like a viewhands / arms / glove mesh.
#[must_use]
pub fn is_viewhands_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("hand") || n.contains("sleeve") || n.contains("arm") || n.contains("glove")
}

/// True when a model name looks like a default/base viewhands model.
#[must_use]
pub fn is_base_viewhands_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("base_viewhands") || n.contains("viewhands_base") || n.contains("viewhands_default") || n.contains("ch_default")
}

/// Picks the default base viewhands model from indexed model names.
#[must_use]
pub fn find_base_viewhands<'a>(names: &[&'a str], stock: Option<&str>) -> Option<&'a str> {
    if let Some(s) = stock.filter(|s| !s.is_empty())
        && let Some(&hit) = names.iter().find(|&&n| n.eq_ignore_ascii_case(s))
    {
        return Some(hit);
    }
    const BASE_CANDIDATES: &[&str] = &[
        "viewmodel_base_viewhands",
        "viewhands_base",
        "base_viewhands",
        "viewhands_default",
        "ch_default_viewhands",
        "ch_sto_default",
        "viewhands_usmc",
        "viewhands_opfor",
        "viewhands_tf141",
    ];
    for wanted in BASE_CANDIDATES {
        if let Some(&hit) = names.iter().find(|&&n| n.eq_ignore_ascii_case(wanted)) {
            return Some(hit);
        }
    }
    names.iter().copied().find(|n| {
        let l = n.to_ascii_lowercase();
        l.contains("viewhands") || l.contains("view_hands") || l.contains("sleeve")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skeleton_sig_computes_fast_intersection_and_flags() {
        let weap = SkeletonSig::from_names(["tag_weapon", "j_gun", "j_bolt", "tag_flash", "tag_clip"]);
        let hands = SkeletonSig::from_names(["TAG_WEAPON", "j_gun", "j_wrist_ri", "j_wrist_le"]);
        let (matched, total) = weap.match_against(&hands);
        assert_eq!((matched, total), (2, 5));
        assert_ne!(weap.role_flags & FLAG_TAG_WEAPON, 0);
        assert_ne!(weap.role_flags & FLAG_TAG_FLASH, 0);
        assert_ne!(weap.role_flags & FLAG_TAG_CLIP, 0);
    }

    #[test]
    fn find_base_viewhands_prefers_stock_then_base() {
        let names = ["viewhands_opfor", "viewmodel_base_viewhands", "viewhands_sniper"];
        assert_eq!(find_base_viewhands(&names, None), Some("viewmodel_base_viewhands"));
        assert_eq!(find_base_viewhands(&names, Some("viewhands_opfor")), Some("viewhands_opfor"));
        assert_eq!(find_base_viewhands(&names, Some("missing_hands")), Some("viewmodel_base_viewhands"));
    }
}
