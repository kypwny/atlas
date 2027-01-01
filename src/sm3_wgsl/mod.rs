//! Direct3D 9 Shader Model 1-3 (`vs_3_0` / `ps_3_0`) bytecode decoder and deterministic WGSL
//! lowering engine for native Vulkan (`wgpu`) execution of retail Call of Duty shaders.
//!
//! Adapted from `iw4L`'s Apache-2.0 `d3d9_sm3` crate (`#![forbid(unsafe_code)]`, see `ATTRIBUTION.md`).

#![allow(
    clippy::all,
    clippy::pedantic,
    dead_code,
    unused_imports,
    unused_variables
)]

pub mod abi;
pub mod bytecode;
pub mod ir;
pub mod wgsl;

pub use abi::{
    AlphaTest, CompareFunc, ConstantSlot, DeclType, PassLoweringAbi, SamplerSlot,
    SamplerTextureDimension, Semantic, VaryingLink, VertexInput, missing_vertex_element,
};
pub use bytecode::{Opcode, ShaderStage, TokenError, TokenStream};
pub use ir::{
    OpcodeSurfaceCoverage, SUPPORTED_OPCODE_SURFACE, Sm3Destination, Sm3Instruction,
    Sm3InstructionBody, Sm3IrError, Sm3LoweringRefusal, Sm3Opcode, Sm3ProgramIr, Sm3Register,
    Sm3RegisterFile, Sm3RelativeAddress, Sm3Source, Sm3SourceModifier, TEXLD_PROJECT,
    decode_sm3_program, named_sm3_opcode_count, validate_supported_opcode_surface,
};
pub use wgsl::{
    PASS_FRAGMENT_ENTRY, PASS_VERTEX_ENTRY, PassWgsl, Sm3Wgsl, Sm3WgslError,
    TEXTURE_TABLE_BINDING_2D, TEXTURE_TABLE_BINDING_3D, TEXTURE_TABLE_BINDING_CUBE,
    TEXTURE_TABLE_BINDING_SAMPLERS, TEXTURE_TABLE_GROUP, lower_pass_to_wgsl, lower_sm3_to_wgsl,
    pass_fragment_alpha_test_entry, texture_slot_rows, texture_slot_word,
};

/// Decodes raw little-endian D3D9 SM1-SM3 bytecode (`vs_3_0` / `ps_3_0`) into structured SM3 IR.
pub fn decode_sm3_bytes(bytes: &[u8]) -> anyhow::Result<Sm3ProgramIr> {
    if bytes.len() < 4 {
        anyhow::bail!("SM3 bytecode too short ({} bytes)", bytes.len());
    }
    let stage = match u16::from_le_bytes([bytes[2], bytes[3]]) {
        0xFFFE => ShaderStage::Vertex,
        0xFFFF => ShaderStage::Pixel,
        other => anyhow::bail!("unrecognized SM3 shader stage token 0x{other:04X}"),
    };
    decode_sm3_program(bytes, stage).map_err(|e| anyhow::anyhow!("SM3 decode error: {e:?}"))
}

/// Lowers a single retail D3D9 SM1-SM3 shader (`vs_3_0` or `ps_3_0`) directly to deterministic WGSL.
pub fn lower_sm3_bytes_to_wgsl(bytes: &[u8]) -> anyhow::Result<Sm3Wgsl> {
    let ir = decode_sm3_bytes(bytes)?;
    lower_sm3_to_wgsl(&ir).map_err(|e| anyhow::anyhow!("SM3 -> WGSL lowering error: {e:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowers_atlas_sm3_sky_and_line_shaders_to_wgsl() {
        let vs_sky = include_bytes!("../../assets/shaders/d3d9_vs_sky.fxc");
        let ps_sky = include_bytes!("../../assets/shaders/d3d9_ps_sky.fxc");
        let vs_line = include_bytes!("../../assets/shaders/d3d9_vs_line.fxc");
        let ps_line = include_bytes!("../../assets/shaders/d3d9_ps_line.fxc");

        for (name, bytes) in [
            ("vs_sky_sm3", &vs_sky[..]),
            ("ps_sky_sm3", &ps_sky[..]),
            ("vs_line_sm3", &vs_line[..]),
            ("ps_line_sm3", &ps_line[..]),
        ] {
            let lowered = lower_sm3_bytes_to_wgsl(bytes)
                .unwrap_or_else(|e| panic!("{name} failed to lower to WGSL: {e:#}"));
            assert!(
                lowered.source.contains("fn "),
                "{name} WGSL missing entry point:\n{}",
                lowered.source
            );
        }
    }
}
