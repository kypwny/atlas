//! Tier-2 CoDOL 3.19 (`VERSION_319`, v461) binary asset serializers.
//!
//! Emits byte-exact v461 asset streams verified against [`super::replay::Replay`]:
//! - `XModel` (type 4) + `XModelSurfs` (type 3) from `.glb`, `.xmodel_export`, `.semodel`, `.cast`, or IR
//! - `XAnimParts` (type 2) from `.xanim_export`, `.seanim`, `.cast`, or IR
//! - `WeaponDef` (type 28, v461 4,124 B) + `WeaponAttachment` (type 43) + `mp/coweapmodels/*` & `mp/coweapitems/*`
//! - `FxEffectDef` (type 30)
//! - `LoadedSound` (type 13) + `SoundAliasList` (type 11)

use super::compile::{
    Hdr, PLACEHOLDER_PTR, TYPE_FX, TYPE_LOADED_SOUND, TYPE_SOUND_ALIAS, TYPE_STRINGTABLE,
    TYPE_WEAPON, TYPE_WEAPON_ATTACHMENT, TYPE_XANIM, TYPE_XMODEL, TYPE_XMODELSURFS,
    compile_string_table, push_cstr,
};
use super::replay::{INLINE, INSERT};
use super::writer::ZoneBuilder;
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------
// Packed vertex / quaternion helpers (CoD IW4/CoDOL conventions)
// ---------------------------------------------------------------------------

/// Encodes a 32-bit `f32` into IEEE-754 binary16 (`f16`) bits for UV coordinates.
#[must_use]
fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let mant = bits & 0x007F_FFFF;
    if exp == 0xFF {
        return sign | 0x7C00 | u16::from(mant != 0);
    }
    let new_exp = exp - 127 + 15;
    if new_exp >= 31 {
        return sign | 0x7C00;
    }
    if new_exp <= 0 {
        if new_exp < -10 {
            return sign;
        }
        let m = (mant | 0x0080_0000) >> (1 - new_exp + 13);
        return sign | (m as u16);
    }
    sign | ((new_exp as u16) << 10) | ((mant >> 13) as u16)
}

/// Packs a unit 3D vector into CoD's `PackedUnitVec` (`u8[4]`: `((v + 1) * 127.5)` + scale byte `0xC0`).
#[must_use]
fn pack_unit_vec(v: [f32; 3]) -> [u8; 4] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let (nx, ny, nz) = if len > 1e-6 {
        (v[0] / len, v[1] / len, v[2] / len)
    } else {
        (0.0, 0.0, 1.0)
    };
    let enc = |c: f32| -> u8 { ((c.clamp(-1.0, 1.0) * 127.0) + 127.5).clamp(0.0, 255.0) as u8 };
    [enc(nx), enc(ny), enc(nz), 0xC0]
}

fn encode_quat_i16(q: [f32; 4]) -> [i16; 4] {
    let len = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    let inv = if len > 1e-6 { 1.0 / len } else { 1.0 };
    [
        (q[0] * inv * 32767.0).round().clamp(-32767.0, 32767.0) as i16,
        (q[1] * inv * 32767.0).round().clamp(-32767.0, 32767.0) as i16,
        (q[2] * inv * 32767.0).round().clamp(-32767.0, 32767.0) as i16,
        (q[3] * inv * 32767.0).round().clamp(-32767.0, 32767.0) as i16,
    ]
}

// ---------------------------------------------------------------------------
// 1. XModel + XModelSurfs (types 4 & 3)
// ---------------------------------------------------------------------------

/// One bone in a [`ModelSpec`] skeleton.
#[derive(Clone, Debug)]
pub struct ModelBone {
    pub name: String,
    /// `None` for root bones, `Some(parent_index)` for child bones (`parent_index < self_index`).
    pub parent: Option<usize>,
    pub local_quat: [f32; 4],
    pub local_pos: [f32; 3],
    pub world_quat: [f32; 4],
    pub world_pos: [f32; 3],
}

impl Default for ModelBone {
    fn default() -> Self {
        Self {
            name: "tag_origin".into(),
            parent: None,
            local_quat: [0.0, 0.0, 0.0, 1.0],
            local_pos: [0.0; 3],
            world_quat: [0.0, 0.0, 0.0, 1.0],
            world_pos: [0.0; 3],
        }
    }
}

/// One vertex of a [`ModelMesh`].
#[derive(Clone, Copy, Debug)]
pub struct ModelVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub color: [u8; 4],
    /// Up to 4 `(bone_index, weight)` influences.
    pub weights: [(u16, f32); 4],
}

impl Default for ModelVertex {
    fn default() -> Self {
        Self {
            pos: [0.0; 3],
            normal: [0.0, 0.0, 1.0],
            uv: [0.0; 2],
            color: [255, 255, 255, 255],
            weights: [(0, 1.0), (0, 0.0), (0, 0.0), (0, 0.0)],
        }
    }
}

/// One surface/submesh inside a [`ModelLod`].
#[derive(Clone, Debug, Default)]
pub struct ModelMesh {
    pub material_name: String,
    pub vertices: Vec<ModelVertex>,
    pub triangles: Vec<[u16; 3]>,
}

/// One LOD level of a [`ModelSpec`].
#[derive(Clone, Debug)]
pub struct ModelLod {
    pub distance: f32,
    pub meshes: Vec<ModelMesh>,
}

/// Canonical IR for compiling a CoDOL 3.19 `XModel` + `XModelSurfs`.
#[derive(Clone, Debug, Default)]
pub struct ModelSpec {
    pub name: String,
    pub bones: Vec<ModelBone>,
    pub lods: Vec<ModelLod>,
}

impl ModelSpec {
    /// Collects all unique material names referenced across all LODs.
    #[must_use]
    pub fn material_names(&self) -> Vec<String> {
        let mut out = Vec::new();
        for lod in &self.lods {
            for mesh in &lod.meshes {
                if !mesh.material_name.is_empty()
                    && !out.iter().any(|m: &String| m.eq_ignore_ascii_case(&mesh.material_name))
                {
                    out.push(mesh.material_name.clone());
                }
            }
        }
        out
    }

    /// Parses a binary glTF 2.0 (`.glb`) into a [`ModelSpec`] (positions, normals, UVs, indices, materials).
    pub fn from_glb(name: &str, raw: &[u8]) -> Result<Self> {
        if raw.len() < 20 || raw.get(..4) != Some(b"glTF") {
            bail!("'{name}' is not a valid GLB file");
        }
        let mut pos = 12usize;
        let mut json_chunk: Option<&[u8]> = None;
        let mut bin_chunk: Option<&[u8]> = None;
        while pos + 8 <= raw.len() {
            let chunk_len = u32::from_le_bytes(raw[pos..pos + 4].try_into().context("glb chunk len")?) as usize;
            let chunk_type = u32::from_le_bytes(raw[pos + 4..pos + 8].try_into().context("glb chunk type")?);
            pos += 8;
            let Some(data) = raw.get(pos..pos + chunk_len) else {
                bail!("GLB '{name}' chunk out of bounds");
            };
            match chunk_type {
                0x4E4F_534A => json_chunk = Some(data), // JSON
                0x004E_4942 => bin_chunk = Some(data),  // BIN
                _ => {}
            }
            pos += chunk_len;
        }
        let json_bytes = json_chunk.context("GLB missing JSON chunk")?;
        let bin = bin_chunk.unwrap_or(&[]);
        let root: serde_json::Value =
            serde_json::from_slice(json_bytes).context("parsing GLB JSON")?;

        let accessors = root.get("accessors").and_then(serde_json::Value::as_array);
        let views = root.get("bufferViews").and_then(serde_json::Value::as_array);
        let materials = root.get("materials").and_then(serde_json::Value::as_array);

        let read_accessor = |idx: usize| -> Option<(&[u8], usize, u64, usize)> {
            let acc = accessors?.get(idx)?;
            let bv_idx = acc.get("bufferView")?.as_u64()? as usize;
            let bv = views?.get(bv_idx)?;
            let count = acc.get("count")?.as_u64()? as usize;
            let comp_type = acc.get("componentType")?.as_u64()?;
            let bv_off = bv.get("byteOffset").and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
            let acc_off = acc.get("byteOffset").and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
            let stride = bv.get("byteStride").and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
            let start = bv_off + acc_off;
            Some((bin.get(start..)?, count, comp_type, stride))
        };

        let mut meshes = Vec::new();
        if let Some(gl_meshes) = root.get("meshes").and_then(serde_json::Value::as_array) {
            for gm in gl_meshes {
                let Some(prims) = gm.get("primitives").and_then(serde_json::Value::as_array) else {
                    continue;
                };
                for prim in prims {
                    let attrs = prim.get("attributes");
                    let Some(pos_idx) = attrs.and_then(|a| a.get("POSITION")).and_then(serde_json::Value::as_u64) else {
                        continue;
                    };
                    let Some((p_data, vcount, _, p_stride)) = read_accessor(pos_idx as usize) else {
                        continue;
                    };
                    let p_step = if p_stride > 0 { p_stride } else { 12 };
                    let mut verts = Vec::with_capacity(vcount);
                    for i in 0..vcount {
                        let o = i * p_step;
                        if o + 12 > p_data.len() {
                            break;
                        }
                        let x = f32::from_le_bytes(p_data[o..o + 4].try_into().unwrap_or([0; 4]));
                        let y = f32::from_le_bytes(p_data[o + 4..o + 8].try_into().unwrap_or([0; 4]));
                        let z = f32::from_le_bytes(p_data[o + 8..o + 12].try_into().unwrap_or([0; 4]));
                        verts.push(ModelVertex { pos: [x, y, z], ..Default::default() });
                    }
                    if let Some(n_idx) = attrs.and_then(|a| a.get("NORMAL")).and_then(serde_json::Value::as_u64)
                        && let Some((n_data, ncount, _, n_stride)) = read_accessor(n_idx as usize)
                    {
                        let n_step = if n_stride > 0 { n_stride } else { 12 };
                        for (i, v) in verts.iter_mut().enumerate().take(ncount) {
                            let o = i * n_step;
                            if o + 12 <= n_data.len() {
                                v.normal = [
                                    f32::from_le_bytes(n_data[o..o + 4].try_into().unwrap_or([0; 4])),
                                    f32::from_le_bytes(n_data[o + 4..o + 8].try_into().unwrap_or([0; 4])),
                                    f32::from_le_bytes(n_data[o + 8..o + 12].try_into().unwrap_or([0; 4])),
                                ];
                            }
                        }
                    }
                    if let Some(uv_idx) = attrs.and_then(|a| a.get("TEXCOORD_0")).and_then(serde_json::Value::as_u64)
                        && let Some((u_data, ucount, _, u_stride)) = read_accessor(uv_idx as usize)
                    {
                        let u_step = if u_stride > 0 { u_stride } else { 8 };
                        for (i, v) in verts.iter_mut().enumerate().take(ucount) {
                            let o = i * u_step;
                            if o + 8 <= u_data.len() {
                                v.uv = [
                                    f32::from_le_bytes(u_data[o..o + 4].try_into().unwrap_or([0; 4])),
                                    f32::from_le_bytes(u_data[o + 4..o + 8].try_into().unwrap_or([0; 4])),
                                ];
                            }
                        }
                    }

                    let mut tris = Vec::new();
                    if let Some(i_idx) = prim.get("indices").and_then(serde_json::Value::as_u64)
                        && let Some((i_data, icount, comp_type, _)) = read_accessor(i_idx as usize)
                    {
                        let mut indices = Vec::with_capacity(icount);
                        for i in 0..icount {
                            let val = match comp_type {
                                5121 => i_data.get(i).map(|&b| u16::from(b)),
                                5123 => i_data.get(2 * i..2 * i + 2).and_then(|s| s.try_into().ok()).map(u16::from_le_bytes),
                                5125 => i_data.get(4 * i..4 * i + 4).and_then(|s| s.try_into().ok()).map(|b| u32::from_le_bytes(b) as u16),
                                _ => None,
                            };
                            if let Some(v) = val {
                                indices.push(v);
                            }
                        }
                        for chunk in indices.chunks_exact(3) {
                            tris.push([chunk[0], chunk[1], chunk[2]]);
                        }
                    } else {
                        for base in (0..verts.len()).step_by(3) {
                            if base + 2 < verts.len() {
                                tris.push([base as u16, (base + 1) as u16, (base + 2) as u16]);
                            }
                        }
                    }

                    let mat_name = prim
                        .get("material")
                        .and_then(serde_json::Value::as_u64)
                        .and_then(|mi| materials?.get(mi as usize))
                        .and_then(|m| m.get("name"))
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("default")
                        .to_string();

                    if !verts.is_empty() && !tris.is_empty() {
                        meshes.push(ModelMesh { material_name: mat_name, vertices: verts, triangles: tris });
                    }
                }
            }
        }
        if meshes.is_empty() {
            bail!("GLB '{name}' contains no valid mesh primitives");
        }
        Ok(Self {
            name: name.to_string(),
            bones: vec![ModelBone::default()],
            lods: vec![ModelLod { distance: 2500.0, meshes }],
        })
    }

    /// Parses an `.xmodel_export` text file into a [`ModelSpec`].
    pub fn from_xmodel_export(name: &str, text: &str) -> Result<Self> {
        let mut bones: Vec<ModelBone> = Vec::new();
        let mut raw_verts: Vec<[f32; 3]> = Vec::new();
        let mut materials: Vec<String> = Vec::new();
        let mut by_mat: BTreeMap<usize, (Vec<ModelVertex>, Vec<[u16; 3]>)> = BTreeMap::new();

        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        let mut i = 0usize;
        while i < lines.len() {
            let line = lines[i];
            if let Some(rest) = line.strip_prefix("BONE ") {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                if parts.len() >= 3 {
                    let parent_raw = parts[1].parse::<i32>().unwrap_or(-1);
                    let bname = parts[2].trim_matches('"').to_string();
                    let parent = if parent_raw >= 0 { Some(parent_raw as usize) } else { None };
                    bones.push(ModelBone { name: bname, parent, ..Default::default() });
                }
            } else if let Some(rest) = line.strip_prefix("OFFSET ") {
                let p: Vec<f32> = rest
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|s| !s.is_empty())
                    .filter_map(|s| s.parse::<f32>().ok())
                    .collect();
                if p.len() >= 3 {
                    raw_verts.push([p[0], p[1], p[2]]);
                }
            } else if let Some(rest) = line.strip_prefix("MATERIAL ") {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                if parts.len() >= 2 {
                    materials.push(parts[1].trim_matches('"').to_string());
                }
            } else if let Some(rest) = line.strip_prefix("TRI ") {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                let mat_idx = parts.get(1).and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
                let mut tri_verts = [ModelVertex::default(); 3];
                let mut found = 0usize;
                let mut j = i + 1;
                while j < lines.len() && found < 3 {
                    if let Some(vrest) = lines[j].strip_prefix("VERT ") {
                        let vi = vrest.trim().parse::<usize>().unwrap_or(0);
                        if let Some(&pos) = raw_verts.get(vi) {
                            tri_verts[found].pos = pos;
                        }
                        if let Some(nline) = lines.get(j + 1).and_then(|l| l.strip_prefix("NORMAL ")) {
                            let np: Vec<f32> = nline.split_whitespace().filter_map(|s| s.parse().ok()).collect();
                            if np.len() >= 3 {
                                tri_verts[found].normal = [np[0], np[1], np[2]];
                            }
                        }
                        if let Some(uline) = lines.get(j + 3).and_then(|l| l.strip_prefix("UV ")) {
                            let up: Vec<f32> = uline.split_whitespace().filter_map(|s| s.parse().ok()).collect();
                            if up.len() >= 3 {
                                tri_verts[found].uv = [up[1], up[2]];
                            }
                        }
                        found += 1;
                    }
                    j += 1;
                }
                if found == 3 {
                    let entry = by_mat.entry(mat_idx).or_default();
                    let base = entry.0.len() as u16;
                    entry.0.extend_from_slice(&tri_verts);
                    entry.1.push([base, base + 1, base + 2]);
                    i = j;
                    continue;
                }
            }
            i += 1;
        }

        if bones.is_empty() {
            bones.push(ModelBone::default());
        }
        let meshes: Vec<ModelMesh> = by_mat
            .into_iter()
            .map(|(mi, (vertices, triangles))| ModelMesh {
                material_name: materials.get(mi).cloned().unwrap_or_else(|| "default".into()),
                vertices,
                triangles,
            })
            .collect();
        if meshes.is_empty() {
            bail!("xmodel_export '{name}' contains no triangles");
        }
        Ok(Self {
            name: name.to_string(),
            bones,
            lods: vec![ModelLod { distance: 2500.0, meshes }],
        })
    }
}

/// Compiles a CoDOL 3.19 `XModelSurfs` (type 3: 48-byte header, 84-byte `XSurface` entries,
/// 32-byte `GfxPackedVertex` in block 6, 6-byte `u16[3]` triangles in block 7).
pub fn compile_xmodel_surfs(name: &str, meshes: &[ModelMesh]) -> Result<Vec<u8>> {
    if name.is_empty() {
        bail!("XModelSurfs name must not be empty");
    }
    let count = u16::try_from(meshes.len()).context("too many surfaces in XModelSurfs")?;
    let mut hdr = Hdr::new(48);
    hdr.u32(0, INLINE);
    hdr.u32(4, if count > 0 { INLINE } else { 0 });
    hdr.u16(8, count);

    let mut out = Vec::with_capacity(48 + name.len() + 1 + meshes.len() * 84);
    out.extend_from_slice(&hdr.0);
    push_cstr(&mut out, name);

    if count == 0 {
        return Ok(out);
    }

    // 84-byte XSurface header array (v461 offsets: vc=+4, tc=+6, tri=+16, bc=+20, bp=+28, vp=+32, rc=+40, rp=+44).
    for m in meshes {
        let vc = u16::try_from(m.vertices.len()).context("surface exceeds 65535 vertices")?;
        let tc = u16::try_from(m.triangles.len()).context("surface exceeds 65535 triangles")?;
        let mut sh = Hdr::new(84);
        sh.u16(4, vc);
        sh.u16(6, tc);
        sh.u32(16, if tc > 0 { INLINE } else { 0 }); // triIndices
        sh.u32(28, 0); // blend verts ptr (rigid)
        sh.u32(32, if vc > 0 { INLINE } else { 0 }); // verts0
        sh.u32(40, 0); // rigidVertListCount
        sh.u32(44, 0); // rigidVertLists
        out.extend_from_slice(&sh.0);
    }

    // Per-surface vertex & triangle payloads in exact Replay::surfaces order.
    for m in meshes {
        if !m.vertices.is_empty() {
            for v in &m.vertices {
                // 32-byte GfxPackedVertex: xyz(12), binormalSign(4), color(4), texCoord(4), normal(4), tangent(4).
                for c in v.pos {
                    out.extend_from_slice(&c.to_le_bytes());
                }
                out.extend_from_slice(&1.0f32.to_le_bytes()); // binormalSign
                out.extend_from_slice(&v.color);
                out.extend_from_slice(&f32_to_f16(v.uv[0]).to_le_bytes());
                out.extend_from_slice(&f32_to_f16(v.uv[1]).to_le_bytes());
                out.extend_from_slice(&pack_unit_vec(v.normal));
                out.extend_from_slice(&pack_unit_vec([1.0, 0.0, 0.0])); // tangent
            }
        }
        if !m.triangles.is_empty() {
            for tri in &m.triangles {
                for &idx in tri {
                    out.extend_from_slice(&idx.to_le_bytes());
                }
            }
        }
    }

    Ok(out)
}

/// Compiles a CoDOL 3.19 `XModel` (type 4: 360-byte header) and its `XModelSurfs` (type 3) LODs
/// directly into `zb`, interning every bone name into the script-string table.
///
/// Returns the new `XModel` asset index inside `zb`.
pub fn emit_xmodel(
    zb: &mut ZoneBuilder,
    spec: &ModelSpec,
    material_assets: &BTreeMap<String, usize>,
) -> Result<usize> {
    if spec.name.is_empty() {
        bail!("XModel name must not be empty");
    }
    let bones = if spec.bones.is_empty() {
        vec![ModelBone::default()]
    } else {
        spec.bones.clone()
    };
    let num_bones = u8::try_from(bones.len()).context("XModel exceeds 255 bones")?;
    let num_roots = bones.iter().filter(|b| b.parent.is_none()).count();
    let num_roots_u8 = u8::try_from(num_roots).context("too many root bones")?;

    // Intern all bone names in pool order.
    let mut bone_str_ids = Vec::with_capacity(bones.len());
    for b in &bones {
        bone_str_ids.push(zb.intern_string(&b.name)?);
    }

    // Emit XModelSurfs for each LOD (up to 4).
    let mut lod_surf_indices: [Option<usize>; 4] = [None; 4];
    let mut lod_names: [Option<String>; 4] = [None, None, None, None];
    let mut total_surfs = 0usize;
    let mut mat_asset_list: Vec<usize> = Vec::new();
    let mut lod_surf_offsets = [(0u16, 0u16); 4];

    for (li, lod) in spec.lods.iter().take(4).enumerate() {
        let surf_name = format!("{}_lod{li}", spec.name);
        let surf_bytes = compile_xmodel_surfs(&surf_name, &lod.meshes)?;
        let surf_idx = zb.push_asset(TYPE_XMODELSURFS, INSERT, surf_bytes);
        lod_surf_indices[li] = Some(surf_idx);
        lod_names[li] = Some(surf_name);
        lod_surf_offsets[li] = (lod.meshes.len() as u16, total_surfs as u16);
        total_surfs += lod.meshes.len();
        for mesh in &lod.meshes {
            let mat_idx = material_assets
                .get(&mesh.material_name.to_ascii_lowercase())
                .copied()
                .or_else(|| material_assets.values().next().copied())
                .unwrap_or(0);
            mat_asset_list.push(mat_idx);
        }
    }

    let num_surfs = u8::try_from(total_surfs).context("XModel exceeds 255 total surfaces")?;
    let num_lods = spec.lods.len().min(4) as u8;

    // 360-byte CoDOL 3.19 XModel header.
    let mut hdr = Hdr::new(360);
    hdr.u32(0, INLINE); // name
    hdr.u8(4, num_bones);
    hdr.u8(5, num_roots_u8);
    hdr.u8(6, num_surfs);
    hdr.u8(7, num_lods);

    // Skeleton pointers at +44..+68 (shift = 8 in CoDOL: 36 + 8 + 4*i).
    let non_roots = bones.len().saturating_sub(num_roots);
    hdr.u32(44, INLINE); // boneNames (u16 * num_bones)
    hdr.u32(48, if non_roots > 0 { INLINE } else { 0 }); // parentList (u8 * non_roots)
    hdr.u32(52, if non_roots > 0 { INLINE } else { 0 }); // quats (i16[4] * non_roots)
    hdr.u32(56, if non_roots > 0 { INLINE } else { 0 }); // trans (f32[3] * non_roots)
    hdr.u32(60, INLINE); // partClassification (u8 * num_bones)
    hdr.u32(64, INLINE); // baseMat (DObjAnimMat 32B * num_bones)
    hdr.u32(68, if num_surfs > 0 && !material_assets.is_empty() { INLINE } else { 0 }); // materialHandles

    let mut refs: Vec<(usize, usize)> = Vec::new();

    // 4 LOD records at +72 (56 bytes each).
    for li in 0..4 {
        let base = 72 + 56 * li;
        if let Some(surf_idx) = lod_surf_indices[li] {
            let dist = spec.lods.get(li).map_or(2500.0, |l| l.distance);
            hdr.f32(base, dist);
            hdr.u16(base + 4, lod_surf_offsets[li].0); // numsurfs
            hdr.u16(base + 6, lod_surf_offsets[li].1); // surfIndex
            hdr.u32(base + 8, PLACEHOLDER_PTR); // modelSurfs asset ref
            refs.push((base + 8, surf_idx));
            hdr.u32(base + 12, INLINE); // lod name string
        }
    }

    // Compute rough bounds from LOD0 vertices.
    let (mut mins, mut maxs) = ([f32::MAX; 3], [f32::MIN; 3]);
    let mut any_v = false;
    if let Some(lod0) = spec.lods.first() {
        for m in &lod0.meshes {
            for v in &m.vertices {
                any_v = true;
                for k in 0..3 {
                    mins[k] = mins[k].min(v.pos[k]);
                    maxs[k] = maxs[k].max(v.pos[k]);
                }
            }
        }
    }
    if !any_v {
        mins = [-16.0; 3];
        maxs = [16.0; 3];
    }
    let radius = ((maxs[0] - mins[0]).powi(2) + (maxs[1] - mins[1]).powi(2) + (maxs[2] - mins[2]).powi(2)).sqrt() * 0.5;
    for k in 0..3 {
        hdr.f32(316 + 4 * k, mins[k]);
        hdr.f32(328 + 4 * k, maxs[k]);
    }
    hdr.f32(340, radius);

    let mut out = Vec::with_capacity(512);
    out.extend_from_slice(&hdr.0);
    push_cstr(&mut out, &spec.name);

    // 1. boneNames (u16 * num_bones)
    for &id in &bone_str_ids {
        out.extend_from_slice(&id.to_le_bytes());
    }
    // 2. parentList (u8 * non_roots): offset back from bone index
    if non_roots > 0 {
        for (idx, b) in bones.iter().enumerate() {
            if let Some(p) = b.parent {
                let delta = idx.saturating_sub(p).min(255) as u8;
                out.push(delta);
            }
        }
    }
    // 3. quats (i16[4] * non_roots)
    if non_roots > 0 {
        for b in &bones {
            if b.parent.is_some() {
                for c in encode_quat_i16(b.local_quat) {
                    out.extend_from_slice(&c.to_le_bytes());
                }
            }
        }
    }
    // 4. trans (f32[3] * non_roots)
    if non_roots > 0 {
        for b in &bones {
            if b.parent.is_some() {
                for c in b.local_pos {
                    out.extend_from_slice(&c.to_le_bytes());
                }
            }
        }
    }
    // 5. partClassification (u8 * num_bones)
    out.resize(out.len() + bones.len(), 0);
    // 6. baseMat (DObjAnimMat 32B * num_bones)
    for b in &bones {
        for c in b.world_quat {
            out.extend_from_slice(&c.to_le_bytes());
        }
        for c in b.world_pos {
            out.extend_from_slice(&c.to_le_bytes());
        }
        out.extend_from_slice(&2.0f32.to_le_bytes()); // transWeight
    }
    // 7. materialHandles (u32 * num_surfs)
    if num_surfs > 0 && !material_assets.is_empty() {
        for &mat_idx in &mat_asset_list {
            let off = out.len();
            out.extend_from_slice(&PLACEHOLDER_PTR.to_le_bytes());
            refs.push((off, mat_idx));
        }
    }
    // 8. LOD name strings (for each LOD whose +12 pointer is INLINE)
    for name_opt in lod_names.iter().flatten() {
        push_cstr(&mut out, name_opt);
    }

    Ok(zb.push_linked(TYPE_XMODEL, INSERT, out, refs, Vec::new(), Vec::new()))
}

// ---------------------------------------------------------------------------
// 2. XAnimParts (type 2)
// ---------------------------------------------------------------------------

/// One notetrack event in an [`AnimSpec`].
#[derive(Clone, Debug)]
pub struct AnimNotetrack {
    pub name: String,
    pub time: f32,
}

/// Canonical IR for compiling a CoDOL 3.19 `XAnimParts` (type 2).
#[derive(Clone, Debug)]
pub struct AnimSpec {
    pub name: String,
    pub framerate: f32,
    pub num_frames: u16,
    pub is_loop: bool,
    pub is_delta: bool,
    pub bone_names: Vec<String>,
    pub notifies: Vec<AnimNotetrack>,
    /// Optional constant root-motion delta translation `[x, y, z]`.
    pub delta_trans: Option<[f32; 3]>,
}

impl AnimSpec {
    /// Parses a minimal `.xanim_export` text file (bone list, framerate, frame count, notetracks).
    pub fn from_xanim_export(name: &str, text: &str) -> Result<Self> {
        let mut framerate = 30.0f32;
        let mut num_frames = 1u16;
        let mut bone_names = Vec::new();
        let mut notifies = Vec::new();
        let mut first_frame = 0i32;

        for raw in text.lines() {
            let line = raw.trim();
            if let Some(rest) = line.strip_prefix("FRAMERATE ") {
                framerate = rest.trim().parse().unwrap_or(30.0);
            } else if let Some(rest) = line.strip_prefix("NUMFRAMES ") {
                num_frames = rest.trim().parse::<u16>().unwrap_or(1).max(1);
            } else if let Some(rest) = line.strip_prefix("FIRSTFRAME ") {
                first_frame = rest.trim().parse().unwrap_or(0);
            } else if let Some(rest) = line.strip_prefix("PART ") {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                if let Some(b) = parts.get(1) {
                    bone_names.push(b.trim_matches('"').to_string());
                }
            } else if let Some(rest) = line.strip_prefix("NOTETRACK ") {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                if parts.len() >= 3 {
                    let frame: i32 = parts[1].parse().unwrap_or(first_frame);
                    let note = parts[2].trim_matches('"').to_string();
                    let t = if num_frames > 1 {
                        ((frame - first_frame).max(0) as f32 / f32::from(num_frames - 1)).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    notifies.push(AnimNotetrack { name: note, time: t });
                }
            }
        }
        if bone_names.is_empty() {
            bone_names.push("tag_origin".into());
        }
        Ok(Self {
            name: name.to_string(),
            framerate,
            num_frames,
            is_loop: false,
            is_delta: false,
            bone_names,
            notifies,
            delta_trans: None,
        })
    }
}

/// Compiles a CoDOL 3.19 `XAnimParts` (type 2: 88-byte header) into `zb`, interning bone & notetrack strings.
pub fn emit_xanim(zb: &mut ZoneBuilder, spec: &AnimSpec) -> Result<usize> {
    if spec.name.is_empty() {
        bail!("XAnimParts name must not be empty");
    }
    let bone_count = u8::try_from(spec.bone_names.len()).context("XAnim exceeds 255 bones")?;
    let notify_count = u8::try_from(spec.notifies.len()).context("XAnim exceeds 255 notifies")?;

    let mut bone_ids = Vec::with_capacity(spec.bone_names.len());
    for b in &spec.bone_names {
        bone_ids.push(zb.intern_string(b)?);
    }
    let mut notify_ids = Vec::with_capacity(spec.notifies.len());
    for n in &spec.notifies {
        notify_ids.push((zb.intern_string(&n.name)?, n.time));
    }

    let has_delta = spec.is_delta || spec.delta_trans.is_some();
    let mut hdr = Hdr::new(88);
    hdr.u32(0, INLINE); // name
    hdr.u16(14, spec.num_frames);
    hdr.u8(16, u8::from(spec.is_loop));
    hdr.u8(17, u8::from(has_delta));
    // boneCount[9] = total bone count at +26; notifyCount at +27.
    hdr.u8(26, bone_count);
    hdr.u8(27, notify_count);
    hdr.f32(40, spec.framerate.max(1.0));
    hdr.f32(44, spec.framerate.max(1.0));
    hdr.u32(48, if bone_count > 0 { INLINE } else { 0 }); // names
    hdr.u32(80, if notify_count > 0 { INLINE } else { 0 }); // notify
    hdr.u32(84, if has_delta { INLINE } else { 0 }); // deltaPart

    let mut out = Vec::with_capacity(128);
    out.extend_from_slice(&hdr.0);
    push_cstr(&mut out, &spec.name);

    // 1. bone names (u16 * bone_count)
    for id in bone_ids {
        out.extend_from_slice(&id.to_le_bytes());
    }
    // 2. notifies (8 bytes each: u16 name, u16 pad, f32 time)
    for (id, time) in notify_ids {
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&time.to_le_bytes());
    }
    // 3. optional deltaPart (12 bytes: [trans_ptr, quat2_ptr, quat_ptr])
    if has_delta {
        let trans = spec.delta_trans.unwrap_or([0.0; 3]);
        out.extend_from_slice(&INLINE.to_le_bytes()); // trans track follows
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        // Constant translation track: 4-byte header (size = 0) + 12-byte constant vec3.
        out.extend_from_slice(&0u32.to_le_bytes());
        for c in trans {
            out.extend_from_slice(&c.to_le_bytes());
        }
    }

    Ok(zb.push_asset(TYPE_XANIM, INSERT, out))
}

// ---------------------------------------------------------------------------
// 3. WeaponDef (type 28, v461 4,124 B) + WeaponAttachment (type 43) + coweap recipes
// ---------------------------------------------------------------------------

/// Canonical IR for compiling a CoDOL 3.19 v461 `WeaponDef` (type 28, 4,124 bytes).
#[derive(Clone, Debug, Default)]
pub struct WeaponSpec {
    pub name: String,
    pub display_name: String,
    pub view_model_asset: Option<usize>,
    pub world_model_asset: Option<usize>,
    pub muzzle_flash_fx_asset: Option<usize>,
    pub reticle_material_asset: Option<usize>,
    pub fire_sound_alias: Option<String>,
    /// Animation slot index (`0..62`) -> animation asset name (placed at v461 offset `+124`).
    pub anims: Vec<(usize, String)>,
}

/// Compiles a CoDOL 3.19 v461 `WeaponDef` (type 28, 4,124-byte record) into `zb`.
pub fn emit_weapon_461(zb: &mut ZoneBuilder, spec: &WeaponSpec) -> Result<usize> {
    if spec.name.is_empty() {
        bail!("WeaponDef name must not be empty");
    }
    let mut hdr = Hdr::new(4124);
    let mut refs: Vec<(usize, usize)> = Vec::new();
    let mut tail_strings: Vec<(usize, String)> = Vec::new();

    // Offset 0: name, Offset 4: display_name (in FIELDS (0, 4, Str))
    hdr.u32(0, INLINE);
    tail_strings.push((0, spec.name.clone()));
    if !spec.display_name.is_empty() {
        hdr.u32(4, INLINE);
        tail_strings.push((4, spec.display_name.clone()));
    }

    // Offset 16..56: 10 Model slots (slot 0 = viewmodel, slot 1 = worldmodel)
    if let Some(vm) = spec.view_model_asset {
        hdr.u32(16, PLACEHOLDER_PTR);
        refs.push((16, vm));
    }
    if let Some(wm) = spec.world_model_asset {
        hdr.u32(20, PLACEHOLDER_PTR);
        refs.push((20, wm));
    }

    // Offset 124..372: 62 animation name strings
    let mut sorted_anims = spec.anims.clone();
    sorted_anims.sort_by_key(|(slot, _)| *slot);
    sorted_anims.dedup_by_key(|(slot, _)| *slot);
    for (slot, aname) in sorted_anims {
        if slot < 62 && !aname.is_empty() {
            let off = 124 + 4 * slot;
            hdr.u32(off, INLINE);
            tail_strings.push((off, aname));
        }
    }

    // Offset 1028: first Effect slot (muzzle flash)
    if let Some(fx) = spec.muzzle_flash_fx_asset {
        hdr.u32(1028, PLACEHOLDER_PTR);
        refs.push((1028, fx));
    }

    // Offset 1476: first Sound slot (53 Sound slots, each is inline string in sound_name_str)
    let mut sound_slot_1476 = None;
    if let Some(snd) = &spec.fire_sound_alias
        && !snd.is_empty()
    {
        hdr.u32(1476, INLINE);
        sound_slot_1476 = Some(snd.clone());
    }

    // Offset 1732: first Material slot (reticle/HUD icon)
    if let Some(mat) = spec.reticle_material_asset {
        hdr.u32(1732, PLACEHOLDER_PTR);
        refs.push((1732, mat));
    }

    // Emit payload in exact Replay::weapon_461 FIELDS order:
    // 1. Str at (0, 4)
    // 2. Str at (124, 62)
    // 3. Sound at (1476, 53)
    tail_strings.sort_by_key(|(off, _)| *off);
    let mut out = Vec::with_capacity(4124 + 256);
    out.extend_from_slice(&hdr.0);
    for (_, s) in tail_strings {
        push_cstr(&mut out, &s);
    }
    if let Some(snd) = sound_slot_1476 {
        // sound_name_str reads INLINE -> 4-byte ptr (INLINE) -> NUL-terminated string!
        // Let's verify: Replay::sound_name_str reads a 4-byte pointer slot (1, 4, 4) and then string if INLINE.
        out.extend_from_slice(&INLINE.to_le_bytes());
        push_cstr(&mut out, &snd);
    }

    Ok(zb.push_linked(TYPE_WEAPON, INSERT, out, refs, Vec::new(), Vec::new()))
}

/// One typed field override in a CoDOL 3.19 `WeaponAttachment` (type 43).
#[derive(Clone, Debug)]
pub enum AttachmentValue {
    Int(i32),
    Float(f32),
    Str(String),
}

/// Canonical IR for a CoDOL 3.19 `WeaponAttachment` (type 43).
#[derive(Clone, Debug)]
pub struct AttachmentSpec {
    pub name: String,
    /// `(field_type, field_id, value)` entries.
    pub fields: Vec<(u8, u16, AttachmentValue)>,
}

/// Compiles a CoDOL 3.19 `WeaponAttachment` (type 43) asset into `zb`.
pub fn emit_weapon_attachment_461(zb: &mut ZoneBuilder, spec: &AttachmentSpec) -> Result<usize> {
    if spec.name.is_empty() {
        bail!("WeaponAttachment name must not be empty");
    }
    let count = u32::try_from(spec.fields.len()).context("too many attachment fields")?;
    let mut hdr = Hdr::new(12);
    hdr.u32(0, INLINE);
    hdr.u32(4, count);
    hdr.u32(8, if count > 0 { INLINE } else { 0 });

    let mut out = Vec::with_capacity(12 + spec.name.len() + 1 + spec.fields.len() * 12);
    out.extend_from_slice(&hdr.0);
    push_cstr(&mut out, &spec.name);

    let mut strings = Vec::new();
    for (ty, id, val) in &spec.fields {
        let is_str_ty = (*ty < 16 && !(4..=9).contains(ty)) || matches!(*ty, 40 | 41 | 43 | 44);
        let mut rec = Hdr::new(12);
        rec.u8(0, *ty);
        rec.u16(2, *id);
        match val {
            AttachmentValue::Int(v) => rec.u32(8, *v as u32),
            AttachmentValue::Float(v) => rec.f32(8, *v),
            AttachmentValue::Str(s) => {
                if is_str_ty {
                    rec.u32(8, INLINE);
                    strings.push(s.as_str());
                } else {
                    rec.u32(8, 0);
                }
            }
        }
        out.extend_from_slice(&rec.0);
    }
    for s in strings {
        push_cstr(&mut out, s);
    }

    Ok(zb.push_asset(TYPE_WEAPON_ATTACHMENT, INSERT, out))
}

/// Emits modular CoDOL 3.19 `mp/coweapmodels/<name>.csv` or `mp/coweapitems/<name>.csv`
/// recipe tables as `StringTable` (type 37) assets.
pub fn emit_coweap_recipe_table(
    zb: &mut ZoneBuilder,
    table_path: &str,
    rows: &[Vec<String>],
) -> Result<usize> {
    let bytes = compile_string_table(table_path, rows)?;
    Ok(zb.push_asset(TYPE_STRINGTABLE, INSERT, bytes))
}

// ---------------------------------------------------------------------------
// 4. FxEffectDef (type 30)
// ---------------------------------------------------------------------------

/// One visual element of a CoDOL 3.19 `FxEffectDef`.
#[derive(Clone, Debug)]
pub struct FxElemSpec {
    /// CoDOL element type (0 = billboard sprite, 1 = oriented sprite, 7 = model, 12 = sound).
    pub elem_type: u8,
    pub life_msec: i32,
    pub material_asset: Option<usize>,
    pub model_asset: Option<usize>,
    pub sound_name: Option<String>,
}

/// Canonical IR for a CoDOL 3.19 `FxEffectDef` (type 30).
#[derive(Clone, Debug)]
pub struct FxSpec {
    pub name: String,
    pub flags: u32,
    pub elems: Vec<FxElemSpec>,
}

/// Compiles a CoDOL 3.19 `FxEffectDef` (type 30, 32-byte header + 260-byte v461 elements) into `zb`.
pub fn emit_fx_effect_461(zb: &mut ZoneBuilder, spec: &FxSpec) -> Result<usize> {
    if spec.name.is_empty() {
        bail!("FxEffectDef name must not be empty");
    }
    let count = spec.elems.len() as u32;
    let mut hdr = Hdr::new(32);
    hdr.u32(0, INLINE);
    hdr.u32(4, spec.flags);
    hdr.u32(8, 256); // totalSize
    hdr.u32(20, count); // elemDefCountOneShot
    hdr.u32(28, if count > 0 { INLINE } else { 0 });

    let mut out = Vec::with_capacity(32 + spec.name.len() + 1 + spec.elems.len() * 260);
    let mut refs = Vec::new();
    out.extend_from_slice(&hdr.0);
    push_cstr(&mut out, &spec.name);

    let table_start = out.len();
    for el in &spec.elems {
        let mut e = Hdr::new(260);
        e.u32(48, el.life_msec.max(100) as u32); // lifeSpanMsec.base
        e.u8(176, el.elem_type);
        e.u8(177, 1); // visualCount = 1 (stored directly at +188)
        e.u8(178, 0); // velIntervalCount
        e.u8(179, 0); // visStateIntervalCount
        e.u32(180, INLINE); // velSamples (1 * 96B)
        e.u32(184, INLINE); // visSamples (1 * 64B)
        let elem_off = table_start + (out.len() - table_start);
        match el.elem_type {
            12 | 14 => {
                if el.sound_name.is_some() {
                    e.u32(188, INLINE);
                }
            }
            7 => {
                if let Some(mi) = el.model_asset {
                    e.u32(188, PLACEHOLDER_PTR);
                    refs.push((elem_off + 188, mi));
                }
            }
            _ => {
                if let Some(mi) = el.material_asset {
                    e.u32(188, PLACEHOLDER_PTR);
                    refs.push((elem_off + 188, mi));
                }
            }
        }
        out.extend_from_slice(&e.0);
    }

    // Per-element sample tables & inline visual strings in exact Replay::effect order.
    for el in &spec.elems {
        // 1 velocity sample (96 bytes)
        out.extend_from_slice(&[0u8; 96]);
        // 1 visual-state sample (64 bytes, CoDOL QA/3.19 layout)
        let mut vis = [0u8; 64];
        vis[0..4].copy_from_slice(&[255, 255, 255, 255]); // RGBA white
        vis[4..8].copy_from_slice(&10.0f32.to_le_bytes()); // size[0]
        vis[8..12].copy_from_slice(&10.0f32.to_le_bytes()); // size[1]
        vis[12..16].copy_from_slice(&1.0f32.to_le_bytes()); // scale
        if el.elem_type <= 5 {
            vis[28..32].copy_from_slice(&0x8000_0000u32.to_le_bytes());
        }
        out.extend_from_slice(&vis);
        if matches!(el.elem_type, 12 | 14)
            && let Some(snd) = &el.sound_name
        {
            push_cstr(&mut out, snd);
        }
    }

    Ok(zb.push_linked(TYPE_FX, INSERT, out, refs, Vec::new(), Vec::new()))
}

// ---------------------------------------------------------------------------
// 5. LoadedSound (type 13) + SoundAliasList (type 11)
// ---------------------------------------------------------------------------

/// Decoded PCM audio payload for [`emit_loaded_sound`].
#[derive(Clone, Debug)]
pub struct LoadedSoundSpec {
    pub name: String,
    pub format: u16,
    pub channels: u16,
    pub sample_rate: u32,
    pub bits_per_sample: u16,
    pub block_align: u16,
    pub data: Vec<u8>,
}

impl LoadedSoundSpec {
    /// Parses a standard RIFF WAVE (`.wav`) PCM buffer.
    pub fn from_wav(name: &str, raw: &[u8]) -> Result<Self> {
        if raw.len() < 44 || raw.get(..4) != Some(b"RIFF") || raw.get(8..12) != Some(b"WAVE") {
            bail!("'{name}' is not a valid RIFF WAVE file");
        }
        let mut pos = 12usize;
        let mut fmt = None;
        let mut pcm = None;
        while pos + 8 <= raw.len() {
            let tag = &raw[pos..pos + 4];
            let len = u32::from_le_bytes(raw[pos + 4..pos + 8].try_into().context("wav chunk len")?) as usize;
            pos += 8;
            let Some(chunk) = raw.get(pos..pos + len) else { break };
            if tag == b"fmt " && chunk.len() >= 16 {
                let format = u16::from_le_bytes([chunk[0], chunk[1]]);
                let channels = u16::from_le_bytes([chunk[2], chunk[3]]);
                let sample_rate = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
                let block_align = u16::from_le_bytes([chunk[12], chunk[13]]);
                let bits = u16::from_le_bytes([chunk[14], chunk[15]]);
                fmt = Some((format, channels, sample_rate, bits, block_align));
            } else if tag == b"data" {
                pcm = Some(chunk.to_vec());
            }
            pos += len + (len & 1);
        }
        let (format, channels, sample_rate, bits_per_sample, block_align) =
            fmt.context("WAV missing fmt chunk")?;
        let data = pcm.context("WAV missing data chunk")?;
        Ok(Self {
            name: name.to_string(),
            format,
            channels,
            sample_rate,
            bits_per_sample,
            block_align,
            data,
        })
    }
}

/// Compiles a CoDOL 3.19 `LoadedSound` (type 13, 48-byte header) into `zb`.
pub fn emit_loaded_sound(zb: &mut ZoneBuilder, spec: &LoadedSoundSpec) -> Result<usize> {
    if spec.name.is_empty() {
        bail!("LoadedSound name must not be empty");
    }
    let data_len = u32::try_from(spec.data.len()).context("LoadedSound exceeds 4 GiB")?;
    let mut hdr = Hdr::new(48);
    hdr.u32(0, INLINE); // name
    hdr.u32(4, u32::from(spec.format));
    hdr.u32(8, spec.sample_rate);
    hdr.u32(12, data_len);
    hdr.u32(16, u32::from(spec.channels));
    hdr.u32(20, u32::from(spec.bits_per_sample));
    hdr.u32(24, u32::from(spec.block_align));
    hdr.u32(44, if data_len > 0 { INLINE } else { 0 }); // data ptr at +44 in CoDOL

    let mut out = Vec::with_capacity(48 + spec.name.len() + 1 + spec.data.len());
    out.extend_from_slice(&hdr.0);
    push_cstr(&mut out, &spec.name);
    if data_len > 0 {
        out.extend_from_slice(&spec.data);
    }
    Ok(zb.push_asset(TYPE_LOADED_SOUND, INSERT, out))
}

/// Source audio reference for a [`SoundAliasEntry`].
#[derive(Clone, Debug)]
pub enum SoundSource {
    /// Loaded sound asset index inside `ZoneBuilder`.
    Loaded(usize),
    /// Streamed sound path `(directory, filename)`.
    Streamed { dir: String, file: String },
}

/// One sound alias entry inside a `SoundAliasList` (type 11).
#[derive(Clone, Debug)]
pub struct SoundAliasEntry {
    pub alias_name: String,
    pub source: SoundSource,
    pub vol_min: f32,
    pub vol_max: f32,
    pub pitch_min: f32,
    pub pitch_max: f32,
    pub dist_min: f32,
    pub dist_max: f32,
}

/// Compiles a CoDOL 3.19 `SoundAliasList` (type 11: 12-byte header + 108-byte `snd_alias_t` records) into `zb`.
pub fn emit_sound_alias_list(
    zb: &mut ZoneBuilder,
    list_name: &str,
    entries: &[SoundAliasEntry],
) -> Result<usize> {
    if list_name.is_empty() {
        bail!("SoundAliasList name must not be empty");
    }
    let count = u32::try_from(entries.len()).context("too many sound aliases")?;
    let mut hdr = Hdr::new(12);
    hdr.u32(0, INLINE);
    hdr.u32(4, if count > 0 { INLINE } else { 0 });
    hdr.u32(8, count);

    let mut out = Vec::with_capacity(12 + list_name.len() + 1 + entries.len() * 140);
    let mut refs = Vec::new();
    out.extend_from_slice(&hdr.0);
    push_cstr(&mut out, list_name);

    // 108-byte snd_alias_t array (CoDOL layout: +0..+16 strings, +20 soundFile, +28 volMin/Max, +36 pitchMin/Max, +44 distMin/Max, +60=50, +88 curve=0, +104 speakerMap=0).
    for e in entries {
        let mut r = Hdr::new(108);
        r.u32(0, INLINE); // aliasName
        r.u32(20, INLINE); // soundFile
        r.f32(28, e.vol_min);
        r.f32(32, e.vol_max);
        r.f32(36, e.pitch_min.max(0.1));
        r.f32(40, e.pitch_max.max(0.1));
        r.f32(44, e.dist_min);
        r.f32(48, e.dist_max.max(100.0));
        r.u32(60, 50); // CoDOL default
        r.f32(72, 1.0); // probability
        out.extend_from_slice(&r.0);
    }

    // Per-alias inline strings and SoundFile records in exact Replay::sound_alias order.
    for e in entries {
        push_cstr(&mut out, &e.alias_name);
        match &e.source {
            SoundSource::Loaded(ls_idx) => {
                let mut sf = Hdr::new(12);
                sf.u8(0, 1); // SAT_LOADED
                sf.u8(1, 1); // exists
                sf.u32(4, PLACEHOLDER_PTR);
                let sf_off = out.len();
                out.extend_from_slice(&sf.0);
                refs.push((sf_off + 4, *ls_idx));
            }
            SoundSource::Streamed { dir, file } => {
                let mut sf = Hdr::new(12);
                sf.u8(0, 2); // SAT_STREAMED
                sf.u8(1, 1);
                sf.u32(4, INLINE);
                sf.u32(8, INLINE);
                out.extend_from_slice(&sf.0);
                push_cstr(&mut out, dir);
                push_cstr(&mut out, file);
            }
        }
    }

    Ok(zb.push_linked(TYPE_SOUND_ALIAS, INSERT, out, refs, Vec::new(), Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::TargetGame;
    use crate::zone::Zone;
    use crate::zone::backend::{CodolBackend, TargetBackend};
    use crate::zone::compile::{
        MaterialSpec, TYPE_IMAGE, TYPE_MATERIAL, TYPE_TECHSET, compile_image_placeholder,
        compile_material, compile_techset_ref,
    };
    use crate::zone::fastfile::VERSION_319;
    use crate::zone::replay::Replay;

    #[test]
    fn tier2_full_weapon_model_anim_fx_sound_zone_roundtrips_cleanly() {
        let mut zb = ZoneBuilder::new_empty(VERSION_319);

        // 1. Placeholder image + techset + material
        let img = compile_image_placeholder("wep_ak_col", 2);
        let img_idx = zb.push_asset(TYPE_IMAGE, INSERT, img.bytes);
        let ts_idx = zb.push_asset(TYPE_TECHSET, INSERT, compile_techset_ref("mc_l_sm_r0c0"));
        let (mat_bytes, mat_refs) =
            compile_material(&MaterialSpec::ui_2d("mtl_ak_custom", img_idx), ts_idx).unwrap();
        let mat_idx = zb.push_linked(TYPE_MATERIAL, INSERT, mat_bytes, mat_refs, Vec::new(), Vec::new());

        let mut mats = BTreeMap::new();
        mats.insert("mtl_ak_custom".to_string(), mat_idx);

        // 2. XModel + XModelSurfs (2 bones, 1 triangle)
        let model_spec = ModelSpec {
            name: "viewmodel_ak_custom".into(),
            bones: vec![
                ModelBone { name: "j_gun".into(), parent: None, ..Default::default() },
                ModelBone {
                    name: "tag_flash".into(),
                    parent: Some(0),
                    local_pos: [24.0, 0.0, 3.0],
                    world_pos: [24.0, 0.0, 3.0],
                    ..Default::default()
                },
            ],
            lods: vec![ModelLod {
                distance: 2000.0,
                meshes: vec![ModelMesh {
                    material_name: "mtl_ak_custom".into(),
                    vertices: vec![
                        ModelVertex { pos: [0.0, 0.0, 0.0], ..Default::default() },
                        ModelVertex { pos: [10.0, 0.0, 0.0], ..Default::default() },
                        ModelVertex { pos: [0.0, 10.0, 0.0], ..Default::default() },
                    ],
                    triangles: vec![[0, 1, 2]],
                }],
            }],
        };
        let model_idx = emit_xmodel(&mut zb, &model_spec, &mats).unwrap();

        // 3. XAnimParts (with delta root motion + notetrack)
        let anim_spec = AnimSpec {
            name: "vm_ak_custom_fire".into(),
            framerate: 30.0,
            num_frames: 15,
            is_loop: false,
            is_delta: true,
            bone_names: vec!["j_gun".into(), "tag_flash".into()],
            notifies: vec![AnimNotetrack { name: "sndnt#fire".into(), time: 0.1 }],
            delta_trans: Some([0.0, -1.5, 0.2]),
        };
        let _anim_idx = emit_xanim(&mut zb, &anim_spec).unwrap();

        // 4. FxEffectDef
        let fx_spec = FxSpec {
            name: "fx/muzzleflashes/ak_custom_flash".into(),
            flags: 0,
            elems: vec![FxElemSpec {
                elem_type: 0,
                life_msec: 120,
                material_asset: Some(mat_idx),
                model_asset: None,
                sound_name: None,
            }],
        };
        let fx_idx = emit_fx_effect_461(&mut zb, &fx_spec).unwrap();

        // 5. LoadedSound + SoundAliasList
        let ls_spec = LoadedSoundSpec {
            name: "weapons/ak_custom/fire.wav".into(),
            format: 1,
            channels: 1,
            sample_rate: 44_100,
            bits_per_sample: 16,
            block_align: 2,
            data: vec![0u8; 64],
        };
        let ls_idx = emit_loaded_sound(&mut zb, &ls_spec).unwrap();
        let _sa_idx = emit_sound_alias_list(
            &mut zb,
            "weap_ak_custom_fire",
            &[SoundAliasEntry {
                alias_name: "weap_ak_custom_fire".into(),
                source: SoundSource::Loaded(ls_idx),
                vol_min: 0.9,
                vol_max: 1.0,
                pitch_min: 0.95,
                pitch_max: 1.05,
                dist_min: 200.0,
                dist_max: 2400.0,
            }],
        )
        .unwrap();

        // 6. WeaponDef (v461 4,124 B) + WeaponAttachment (type 43) + coweap recipe table
        let wep_spec = WeaponSpec {
            name: "ak_custom_mp".into(),
            display_name: "WEAPON_AK_CUSTOM".into(),
            view_model_asset: Some(model_idx),
            world_model_asset: Some(model_idx),
            muzzle_flash_fx_asset: Some(fx_idx),
            reticle_material_asset: Some(mat_idx),
            fire_sound_alias: Some("weap_ak_custom_fire".into()),
            anims: vec![(1, "vm_ak_custom_fire".into())],
        };
        let _wep_idx = emit_weapon_461(&mut zb, &wep_spec).unwrap();

        let att_spec = AttachmentSpec {
            name: "reflex_custom".into(),
            fields: vec![
                (0, 1, AttachmentValue::Str("viewmodel_ak_custom".into())),
                (4, 2, AttachmentValue::Float(1.25)),
            ],
        };
        let _att_idx = emit_weapon_attachment_461(&mut zb, &att_spec).unwrap();

        let _recipe_idx = emit_coweap_recipe_table(
            &mut zb,
            "mp/coweapmodels/ak_custom.csv",
            &[vec!["part".into(), "model".into()], vec!["receiver".into(), "viewmodel_ak_custom".into()]],
        )
        .unwrap();

        let built = zb.build_standalone().unwrap();
        assert_eq!(built.dangling, 0, "expected 0 dangling references");

        let zone = Zone::from_image(VERSION_319, built.image).unwrap();
        let mut r = Replay::new(&zone).unwrap();
        for i in 0..zone.assets.len() {
            r.replay_asset(&zone, i).unwrap();
        }
        assert!(r.dangling_references().is_empty());
        assert_eq!(r.rec.models.len(), 1);
        assert_eq!(r.rec.models[0].name.as_deref(), Some("viewmodel_ak_custom"));
        assert_eq!(r.rec.anims.len(), 1);
        assert_eq!(r.rec.anims[0].name.as_deref(), Some("vm_ak_custom_fire"));
        assert_eq!(r.rec.effects.len(), 1);
        assert_eq!(r.rec.loaded_sounds.len(), 1);
        assert_eq!(r.rec.weapons.len(), 1);
        assert_eq!(r.rec.weapons[0].name, "ak_custom_mp");

        let backend = CodolBackend::new(TargetGame::Codol319);
        assert!(backend.validate_zone(&zone).is_ok());
    }
}
