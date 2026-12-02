//! Pure-Rust Direct3D DXBC shader reflection (`RDEF` chunk: `$Globals` constant
//! buffers, variable offsets, and texture/sampler bindings).
//!
//! Mirrors Saluki's `D3DReflect` / `$Globals` extraction offline without
//! requiring `d3dcompiler_47.dll`.

use anyhow::{Result, bail};
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub struct ShaderVar {
    pub name: String,
    pub start_offset: u32,
    pub size: u32,
}

#[derive(Clone, Debug)]
pub struct ConstantBuffer {
    pub name: String,
    pub size: u32,
    pub vars: Vec<ShaderVar>,
}

#[derive(Clone, Debug)]
pub struct ResourceBinding {
    pub name: String,
    pub input_type: u32,
    pub bind_point: u32,
    pub bind_count: u32,
}

#[derive(Clone, Debug)]
pub struct ShaderReflection {
    pub target: String,
    pub constant_buffers: Vec<ConstantBuffer>,
    pub bindings: Vec<ResourceBinding>,
}

fn u32le(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4).map(|w| u32::from_le_bytes(w.try_into().unwrap()))
}

fn cstr_at(b: &[u8], o: usize) -> String {
    let Some(rest) = b.get(o..) else { return String::new() };
    let end = rest.iter().position(|&c| c == 0).unwrap_or(rest.len());
    String::from_utf8_lossy(&rest[..end]).into_owned()
}

/// Parses a DXBC container (`b"DXBC"`) and reflects its `RDEF` chunk.
pub fn reflect_dxbc(data: &[u8]) -> Result<ShaderReflection> {
    if data.len() < 32 || &data[..4] != b"DXBC" {
        bail!("not a DXBC shader container");
    }
    let chunk_count = u32le(data, 28).unwrap_or(0) as usize;
    let mut rdef_slice: Option<&[u8]> = None;
    for i in 0..chunk_count {
        let Some(off) = u32le(data, 32 + i * 4).map(|v| v as usize) else { break };
        if off + 8 > data.len() {
            continue;
        }
        let fourcc = &data[off..off + 4];
        let size = u32le(data, off + 4).unwrap_or(0) as usize;
        if fourcc == b"RDEF" && off + 8 + size <= data.len() {
            rdef_slice = Some(&data[off + 8..off + 8 + size]);
            break;
        }
    }
    let Some(rdef) = rdef_slice else {
        bail!("DXBC container has no RDEF reflection chunk");
    };
    if rdef.len() < 28 {
        bail!("RDEF chunk too short");
    }
    let cb_count = u32le(rdef, 0).unwrap_or(0) as usize;
    let cb_offset = u32le(rdef, 4).unwrap_or(0) as usize;
    let rb_count = u32le(rdef, 8).unwrap_or(0) as usize;
    let rb_offset = u32le(rdef, 12).unwrap_or(0) as usize;
    let ver_word = u32le(rdef, 16).unwrap_or(0);
    let shader_type = (ver_word >> 16) as u16;
    let major = (ver_word >> 4) & 0xF;
    let minor = ver_word & 0xF;
    let kind = match shader_type {
        0xFFFF => "ps",
        0xFFFE => "vs",
        0x4753 => "gs",
        0x4853 => "hs",
        0x4453 => "ds",
        0x4353 => "cs",
        _ => "sh",
    };
    let target = format!("{kind}_{major}_{minor}");

    let mut constant_buffers = Vec::with_capacity(cb_count);
    for i in 0..cb_count {
        let o = cb_offset + i * 24;
        if o + 24 > rdef.len() {
            break;
        }
        let name = cstr_at(rdef, u32le(rdef, o).unwrap_or(0) as usize);
        let var_count = u32le(rdef, o + 4).unwrap_or(0) as usize;
        let var_offset = u32le(rdef, o + 8).unwrap_or(0) as usize;
        let size = u32le(rdef, o + 12).unwrap_or(0);
        let var_stride = if major >= 5 { 40 } else { 24 };
        let mut vars = Vec::with_capacity(var_count);
        for v in 0..var_count {
            let vo = var_offset + v * var_stride;
            if vo + 12 > rdef.len() {
                break;
            }
            vars.push(ShaderVar {
                name: cstr_at(rdef, u32le(rdef, vo).unwrap_or(0) as usize),
                start_offset: u32le(rdef, vo + 4).unwrap_or(0),
                size: u32le(rdef, vo + 8).unwrap_or(0),
            });
        }
        constant_buffers.push(ConstantBuffer { name, size, vars });
    }

    let mut bindings = Vec::with_capacity(rb_count);
    for i in 0..rb_count {
        let o = rb_offset + i * 32;
        if o + 32 > rdef.len() {
            break;
        }
        bindings.push(ResourceBinding {
            name: cstr_at(rdef, u32le(rdef, o).unwrap_or(0) as usize),
            input_type: u32le(rdef, o + 4).unwrap_or(0),
            bind_point: u32le(rdef, o + 12).unwrap_or(0),
            bind_count: u32le(rdef, o + 16).unwrap_or(0),
        });
    }

    Ok(ShaderReflection { target, constant_buffers, bindings })
}

impl ShaderReflection {
    pub fn globals(&self) -> Option<&ConstantBuffer> {
        self.constant_buffers.iter().find(|c| c.name == "$Globals")
    }

    pub fn to_json(&self) -> Value {
        json!({
            "target": self.target,
            "constant_buffers": self.constant_buffers.iter().map(|c| json!({
                "name": c.name,
                "size": c.size,
                "vars": c.vars.iter().map(|v| json!({
                    "name": v.name,
                    "offset": v.start_offset,
                    "size": v.size,
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "bindings": self.bindings.iter().map(|b| json!({
                "name": b.name,
                "type": b.input_type,
                "bind_point": b.bind_point,
                "bind_count": b.bind_count,
            })).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reflects_synthetic_dxbc_globals() {
        // Build minimal DXBC with 1 RDEF chunk containing `$Globals` + 1 float4 variable
        let mut rdef = vec![0u8; 28 + 24 + 40 + 32];
        let str_globals = 28 + 24 + 40;
        rdef[str_globals..str_globals + 9].copy_from_slice(b"$Globals\0");
        let str_var = str_globals + 9;
        rdef[str_var..str_var + 10].copy_from_slice(b"colorTint\0");

        // RDEF header: 1 cbuffer @ 28, 0 bindings, ps_5_0 (0xFFFF_0050)
        rdef[0..4].copy_from_slice(&1u32.to_le_bytes());
        rdef[4..8].copy_from_slice(&28u32.to_le_bytes());
        rdef[16..20].copy_from_slice(&0xFFFF_0050u32.to_le_bytes());
        // cbuffer entry @ 28: name, 1 var @ 52, size 16
        rdef[28..32].copy_from_slice(&(str_globals as u32).to_le_bytes());
        rdef[32..36].copy_from_slice(&1u32.to_le_bytes());
        rdef[36..40].copy_from_slice(&52u32.to_le_bytes());
        rdef[40..44].copy_from_slice(&16u32.to_le_bytes());
        // var entry @ 52: name, offset 0, size 16
        rdef[52..56].copy_from_slice(&(str_var as u32).to_le_bytes());
        rdef[56..60].copy_from_slice(&0u32.to_le_bytes());
        rdef[60..64].copy_from_slice(&16u32.to_le_bytes());

        let mut dxbc = vec![0u8; 36];
        dxbc[0..4].copy_from_slice(b"DXBC");
        dxbc[28..32].copy_from_slice(&1u32.to_le_bytes());
        dxbc[32..36].copy_from_slice(&36u32.to_le_bytes());
        dxbc.extend_from_slice(b"RDEF");
        dxbc.extend_from_slice(&(rdef.len() as u32).to_le_bytes());
        dxbc.extend_from_slice(&rdef);

        let r = reflect_dxbc(&dxbc).unwrap();
        assert_eq!(r.target, "ps_5_0");
        let g = r.globals().expect("$Globals");
        assert_eq!(g.size, 16);
        assert_eq!(g.vars[0].name, "colorTint");
    }
}
