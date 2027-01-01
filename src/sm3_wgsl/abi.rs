//! D3D9 vertex declaration, semantic, and alpha-test ABI types for SM3.0 -> WGSL lowering.
//!
//! Adapted from `iw4L` (`d3d9_sm3`, `d3d9_decl`, `d3d9_state`), licensed under Apache-2.0
//! (compatible with GPL-3.0-only; see `ATTRIBUTION.md`).

use super::ir::Sm3Register;

pub const D3DDECLUSAGE_POSITION: u8 = 0;
pub const D3DDECLUSAGE_NORMAL: u8 = 3;
pub const D3DDECLUSAGE_TEXCOORD: u8 = 5;
pub const D3DDECLUSAGE_COLOR: u8 = 10;
pub const D3DDECLUSAGE_DEPTH: u8 = 12;

pub const ALPHA_REF_SCALE: f32 = 255.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeclType {
    Float2,
    Float16x2,
    Float3,
    Float4,
    D3dColor,
    UByte4,
    UByte4N,
    Unknown(u8),
}

impl DeclType {
    #[must_use]
    pub const fn from_raw(raw: u8) -> Self {
        match raw {
            1 => Self::Float2,
            15 => Self::Float16x2,
            2 => Self::Float3,
            3 => Self::Float4,
            4 => Self::D3dColor,
            5 => Self::UByte4,
            8 => Self::UByte4N,
            value => Self::Unknown(value),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Semantic {
    pub usage: u8,
    pub usage_index: u8,
}

impl Semantic {
    #[must_use]
    pub const fn new(usage: u8, usage_index: u8) -> Self {
        Self { usage, usage_index }
    }

    #[must_use]
    pub const fn position(usage_index: u8) -> Self {
        Self::new(D3DDECLUSAGE_POSITION, usage_index)
    }

    #[must_use]
    pub const fn texcoord(usage_index: u8) -> Self {
        Self::new(D3DDECLUSAGE_TEXCOORD, usage_index)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CompareFunc {
    Never,
    Less,
    Equal,
    LessEqual,
    Greater,
    NotEqual,
    GreaterEqual,
    Always,
    Unknown(u32),
}

impl CompareFunc {
    #[must_use]
    pub const fn from_raw(raw: u32) -> Self {
        match raw {
            1 => Self::Never,
            2 => Self::Less,
            3 => Self::Equal,
            4 => Self::LessEqual,
            5 => Self::Greater,
            6 => Self::NotEqual,
            7 => Self::GreaterEqual,
            8 => Self::Always,
            value => Self::Unknown(value),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AlphaTest {
    pub func: CompareFunc,
    pub reference: u8,
}

impl AlphaTest {
    #[must_use]
    pub const fn from_raw(func: u32, reference: u8) -> Self {
        Self {
            func: CompareFunc::from_raw(func),
            reference,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SamplerTextureDimension {
    D2,
    Cube,
    D3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VertexInput {
    pub register: Sm3Register,
    pub location: Option<u32>,
    pub decl_type: Option<DeclType>,
    pub semantic: Semantic,
}

#[must_use]
pub fn missing_vertex_element(semantic: Semantic) -> [f32; 4] {
    match semantic.usage {
        D3DDECLUSAGE_COLOR | D3DDECLUSAGE_TEXCOORD => [0.0, 0.0, 0.0, 1.0],
        _ => [0.0, 0.0, 0.0, 0.0],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VaryingLink {
    pub semantic: Semantic,
    pub vertex_register: Sm3Register,
    pub pixel_register: Option<Sm3Register>,
    pub location: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConstantSlot {
    pub register: u16,
    pub program_defined: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SamplerSlot {
    pub register: u16,
    pub dimension: SamplerTextureDimension,
    pub depth_compare: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PassLoweringAbi {
    pub vertex_inputs: Vec<VertexInput>,
    pub position: VaryingLink,
    pub varyings: Vec<VaryingLink>,
    pub vertex_constants: Vec<ConstantSlot>,
    pub pixel_constants: Vec<ConstantSlot>,
    pub samplers: Vec<SamplerSlot>,
    pub alpha_tests: Vec<AlphaTest>,
    pub depth_to_colour: bool,
}
