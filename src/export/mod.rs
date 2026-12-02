//! Model export: the shared in-memory model and the writers (SEModel, OBJ, glTF, XMODEL_EXPORT, XANIM_EXPORT, Cast).

pub mod cast;
pub mod gdt;
pub mod gltf;
pub mod obj;
pub mod seanim;
pub mod semodel;
pub mod t6;
pub mod weapon;
pub mod xanim_export;
pub mod xmodel_export;

use crate::model::Model;
use crate::modelindex::{MaterialState, ModelIndex, SurfaceTextures};
use std::collections::HashMap;

/// One drawable piece (a surface of the streamed model).
#[derive(Clone, Debug, Default)]
pub struct Part {
    pub name: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub uvs1: Vec<[f32; 2]>,
    pub colors: Vec<[u8; 4]>,
    /// (bone, weight) per vertex; weights sum to 1.
    pub weights: Vec<Vec<(u32, f32)>>,
    /// Triangles exactly as stored (the game's winding).
    pub faces: Vec<[u32; 3]>,
    /// Index into `ExportModel::materials`.
    pub material: usize,
}

#[derive(Clone, Debug, Default)]
pub struct ExportMaterial {
    pub name: String,
    pub textures: SurfaceTextures,
    pub state: Option<MaterialState>,
    pub techset: Option<String>,
    pub constants: Vec<(String, [f32; 4])>,
}

#[derive(Clone, Debug, Default)]
pub struct ExportBone {
    pub name: String,
    pub parent: i32,
    /// Position and rotation (x, y, z, w) relative to the parent, in the game's units.
    pub local: ([f32; 3], [f32; 4]),
    /// The same in model space.
    pub global: ([f32; 3], [f32; 4]),
}

#[derive(Clone, Debug, Default)]
pub struct ExportModel {
    pub name: String,
    pub parts: Vec<Part>,
    pub materials: Vec<ExportMaterial>,
    /// Empty when the skeleton is not known; writers then use a single root bone.
    pub bones: Vec<ExportBone>,
}

impl ExportModel {
    /// Builds from a streamed model. `file` is the streamed file's name, used with `index` to find each
    /// surface's material and textures.
    pub fn from_streamed(model: &Model, index: Option<&ModelIndex>, file: &str) -> ExportModel {
        let weights = model.skin_weights();
        // name the export after the model the zones call it, when the index knows
        let name = index.and_then(|i| i.find_file(file)).map(|(m, _)| m.name.clone()).unwrap_or_else(|| file.to_string());
        let mut out = ExportModel { name, ..Default::default() };
        if let Some(sk) = index.and_then(|i| i.find_file(file)).and_then(|(m, _)| m.skeleton.as_ref()) {
            for (i, name) in sk.names.iter().enumerate() {
                out.bones.push(ExportBone {
                    name: name.clone(),
                    parent: sk.parents[i],
                    local: (sk.local[i].1, sk.local[i].0),
                    global: (sk.global[i].1, sk.global[i].0),
                });
            }
        }
        for (k, s) in model.surfaces.iter().enumerate() {
            let material = index.and_then(|i| i.surface_material(file, k));
            let name = material.map(|m| m.name.trim_start_matches(',').to_string()).unwrap_or_else(|| format!("material_{k}"));
            let slot = match out.materials.iter().position(|m| m.name == name) {
                Some(i) => i,
                None => {
                    out.materials.push(ExportMaterial {
                        name,
                        textures: index.map(|i| i.surface_textures(file, model.surfaces.len())[k].clone()).unwrap_or_default(),
                        state: material.and_then(|m| m.render),
                        techset: material.and_then(|m| m.techset.clone()),
                        constants: material.map(|m| m.constants.clone()).unwrap_or_default(),
                    });
                    out.materials.len() - 1
                }
            };
            out.parts.push(Part {
                name: format!("{}_{k}", out.name),
                positions: s.vertices.iter().map(|v| v.pos).collect(),
                normals: s.vertices.iter().map(|v| v.normal).collect(),
                uvs: s.vertices.iter().map(|v| v.uv).collect(),
                uvs1: Vec::new(),
                colors: s.vertices.iter().map(|v| v.color).collect(),
                weights: weights[k].iter().map(|w| if w.is_empty() { vec![(0, 1.0)] } else { w.clone() }).collect(),
                faces: s.indices.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect(),
                material: slot,
            });
        }
        out
    }
}

/// Game-axis conversion used by the OBJ and glTF writers, the same as OpenAssetTools: (x, y, z) -> (x, z, -y).
pub fn to_y_up(p: [f32; 3]) -> [f32; 3] {
    [p[0], p[2], -p[1]]
}

impl ExportModel {
    /// Every image the materials refer to (colour, normal, specular, detail, gloss, ao, emissive, camo, extra), each once.
    pub fn image_names(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for m in &self.materials {
            let slots = [
                &m.textures.color,
                &m.textures.normal,
                &m.textures.spec,
                &m.textures.detail,
                &m.textures.gloss,
                &m.textures.ao,
                &m.textures.emissive,
                &m.textures.camo,
            ];
            for n in slots.into_iter().flatten().chain(m.textures.extra.iter().map(|(_, n)| n)) {
                let n = n.trim_start_matches(',').to_string();
                if !n.is_empty() && !v.contains(&n) {
                    v.push(n);
                }
            }
        }
        v
    }

    /// Bones to write: the recorded skeleton, or a single root at the origin that every vertex follows.
    pub fn bones_or_default(&self) -> Vec<ExportBone> {
        if !self.bones.is_empty() {
            return self.bones.clone();
        }
        vec![ExportBone { name: "tag_origin".into(), parent: -1, local: ([0.0; 3], [0.0, 0.0, 0.0, 1.0]), global: ([0.0; 3], [0.0, 0.0, 0.0, 1.0]) }]
    }

    /// File name for an image as the writers refer to it (`<name>.png`, without a leading comma).
    pub fn image_file(name: &str) -> String {
        Self::image_file_ext(name, "png")
    }

    /// File name for an image with the given extension (`<name>.<ext>`, without a leading comma).
    pub fn image_file_ext(name: &str, ext: &str) -> String {
        format!("{}.{ext}", name.trim_start_matches(','))
    }
}

/// Replays the game folder's zones and decodes the animations whose names match (exact names, or a prefix ending in `*`);
/// the first definition of a name wins. Takes a while (every zone is read).
pub fn find_animations(root: &std::path::Path, names: &[String]) -> anyhow::Result<(Vec<crate::anim::Animation>, Vec<String>)> {
    let key = crate::zone::export::find_key(root)?;
    let (mut found, mut problems) = (Vec::<crate::anim::Animation>::new(), Vec::new());
    for path in crate::zone::export::zone_files(root) {
        let Ok(z) = crate::zone::Zone::open_shared(&path, &key) else { continue };
        for raw in crate::zone::export::zone_anims(&z) {
            let wanted = names.iter().any(|n| match n.strip_suffix('*') {
                Some(prefix) => raw.name.starts_with(prefix),
                None => raw.name == *n,
            });
            if wanted && !found.iter().any(|a| a.name == raw.name) {
                match raw.decode() {
                    Ok(a) => found.push(a),
                    Err(e) => problems.push(format!("{}: {e:#}", raw.name)),
                }
            }
        }
    }
    Ok((found, problems))
}

/// Which files to write.
#[derive(Clone, Copy, Debug)]
pub struct Formats {
    pub glb: bool,
    pub obj: bool,
    pub xmodel_export: bool,
    pub xanim_export: bool,
    pub semodel: bool,
    /// A Cast file (`xmodel/<name>.cast`) with the model and every animation given, for Blender and Maya.
    pub cast: bool,
    /// Also write each animation as its own `xanim/<name>.cast`.
    pub separate_cast_anims: bool,
    /// Write each animation given to `export` as `xanim/<name>.seanim`.
    pub seanim: bool,
}

impl Default for Formats {
    fn default() -> Self {
        Formats { glb: true, obj: false, xmodel_export: false, xanim_export: false, semodel: false, cast: false, separate_cast_anims: false, seanim: true }
    }
}

#[derive(Clone, Debug)]
pub struct Options {
    pub formats: Formats,
    /// Also write the textures the model's materials use and embed them in the glTF.
    pub images: bool,
    /// Loose image output format (PNG, TGA, TIFF, DDS).
    pub image_format: crate::imgexport::ImageFormat,
    /// Normal map Z-rebuild & Y-orientation convention for loose images.
    pub normal_fix: crate::imgexport::NormalFix,
    /// How CoD normal-map XY channels are decoded before rebuilding Z.
    pub normal_mode: crate::imgexport::NormalDecodeMode,
    /// How packed specular/gloss maps are split or converted to PBR.
    pub texture_pack: crate::imgexport::TexturePackMode,
    /// Multiplies positions; 1.0 keeps the game's inches. SEModel is always written in centimetres on top of this.
    pub scale: f32,
    /// The unit the files are written in. `Default` keeps each format as it was (glTF, OBJ and XMODEL_EXPORT in the game's
    /// inches, SEModel and Cast in centimetres) and `scale` multiplies that; any other unit makes every format use it, then
    /// `scale` multiplies that.
    pub unit: Unit,
    /// Key every frame of each animation instead of the game's sparse keys.
    pub bake: bool,
}

/// The unit of the exported positions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Unit {
    #[default]
    Default,
    Inches,
    Centimeters,
    Meters,
}

impl Unit {
    pub const ALL: [(Unit, &'static str); 4] = [(Unit::Default, "Each format's own"), (Unit::Inches, "Inches (game)"), (Unit::Centimeters, "Centimeters"), (Unit::Meters, "Meters")];

    pub fn code(self) -> &'static str {
        match self {
            Unit::Default => "default",
            Unit::Inches => "inches",
            Unit::Centimeters => "cm",
            Unit::Meters => "m",
        }
    }

    pub fn from_code(s: &str) -> Option<Unit> {
        Some(match s.to_ascii_lowercase().as_str() {
            "default" | "auto" => Unit::Default,
            "in" | "inch" | "inches" => Unit::Inches,
            "cm" | "centimeter" | "centimeters" | "centimetre" | "centimetres" => Unit::Centimeters,
            "m" | "meter" | "meters" | "metre" | "metres" => Unit::Meters,
            _ => return None,
        })
    }

    /// Game units (inches) to this unit.
    fn per_inch(self) -> f32 {
        match self {
            Unit::Default | Unit::Inches => 1.0,
            Unit::Centimeters => 2.54,
            Unit::Meters => 0.0254,
        }
    }
}

impl Default for Options {
    fn default() -> Self {
        Options {
            formats: Formats::default(),
            images: true,
            image_format: crate::imgexport::ImageFormat::Png,
            normal_fix: crate::imgexport::NormalFix::None,
            normal_mode: crate::imgexport::NormalDecodeMode::Auto,
            texture_pack: crate::imgexport::TexturePackMode::Raw,
            scale: 1.0,
            unit: Unit::Default,
            bake: false,
        }
    }
}

impl Options {
    /// The factor for the writers that take the game's inches (glTF, OBJ, XMODEL_EXPORT).
    pub fn scale_inches(&self) -> f32 {
        self.scale * self.unit.per_inch()
    }

    /// The factor for the writers that already convert inches to centimetres themselves (SEModel, SEAnim, Cast): they multiply
    /// by 2.54, so the factor they are given is the wanted unit over centimetres.
    pub fn scale_centimeters(&self) -> f32 {
        match self.unit {
            Unit::Default => self.scale,
            u => self.scale * u.per_inch() / 2.54,
        }
    }
}

/// Characters that cannot be in a file name.
fn safe(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') { c } else { '_' }).collect()
}

/// The default folder of an export: `base/<label>` (the item's name, or a collective name such as `animations`), so
/// every export lands in a folder named after what it holds. Only the last path part of `label` is used.
pub fn named_dir(base: &std::path::Path, label: &str) -> std::path::PathBuf {
    let leaf = label.rsplit(['/', '\\']).next().unwrap_or(label);
    let s = safe(leaf);
    base.join(if s.is_empty() { "export".to_string() } else { s })
}

fn png_bytes(rgba: &[u8], w: u32, h: u32) -> anyhow::Result<Vec<u8>> {
    let mut out = Vec::new();
    image::write_buffer_with_format(&mut std::io::Cursor::new(&mut out), rgba, w, h, image::ColorType::Rgba8, image::ImageFormat::Png)?;
    Ok(out)
}

/// Writes the model under `dir`: `xmodel/<name>.<ext>` for each format, `xanim/<name>.<ext>` for animations, and
/// `images/<image>.<ext>` for its textures. Returns the files written and the image names that could not be loaded.
pub fn export(model: &ExportModel, dir: &std::path::Path, catalog: Option<&crate::source::Catalog>, opts: &Options, anims: &[crate::anim::Animation]) -> anyhow::Result<(Vec<std::path::PathBuf>, Vec<String>)> {
    use crate::imgexport::{self, ImageFormat, NormalFix, TexturePackMode};
    use anyhow::Context;
    let mut model = model.clone();
    let mut written = Vec::new();
    let mut missing = Vec::new();
    let base = safe(&model.name);
    let xdir = dir.join("xmodel");
    std::fs::create_dir_all(&xdir).with_context(|| xdir.display().to_string())?;

    let ext = opts.image_format.extension();
    let mut raw_files: HashMap<String, Vec<u8>> = HashMap::new();
    let mut embedded: HashMap<String, Vec<u8>> = HashMap::new();
    if opts.images {
        let normals: Vec<String> = model
            .materials
            .iter()
            .filter_map(|m| m.textures.normal.clone())
            .map(|n| n.trim_start_matches(',').to_ascii_lowercase())
            .collect();
        let specs: Vec<String> = model
            .materials
            .iter()
            .filter_map(|m| m.textures.spec.clone())
            .map(|n| n.trim_start_matches(',').to_ascii_lowercase())
            .collect();

        if let Some(cat) = catalog {
            for name in model.image_names() {
                let lower = name.trim_start_matches(',').to_ascii_lowercase();
                let is_normal = normals.contains(&lower) || imgexport::looks_like_normal_map(&lower, false);
                let is_spec = specs.contains(&lower);

                match crate::modeltex::load_image(cat, &name) {
                    Ok(img) => {
                        let m = &img.mips[0];
                        let file_png = ExportModel::image_file(&name);
                        let file_out = ExportModel::image_file_ext(&name, ext);

                        // glTF always embeds PNGs with standard OpenGL normal map reconstruction
                        let gltf_png = if is_normal {
                            png_bytes(&gltf::normal_map_to_standard(&m.rgba), m.width, m.height)?
                        } else {
                            png_bytes(&m.rgba, m.width, m.height)?
                        };
                        embedded.insert(file_png, gltf_png);

                        // Loose output image: lossless DDS passthrough when possible, otherwise decoded + repaired/packed
                        let idir = dir.join("images");
                        if opts.image_format == ImageFormat::Dds && (!is_normal || opts.normal_fix == NormalFix::None) && !(is_spec && opts.texture_pack != TexturePackMode::Raw) {
                            if let Ok(idx) = cat.entries.binary_search_by(|e| e.name.as_str().cmp(lower.as_str())) {
                                let entry = &cat.entries[idx];
                                if let Some(v) = entry.variants.iter().filter(|v| v.header.is_some()).max_by_key(|v| v.header.as_ref().map_or(0, |h| h.width as u64 * h.height as u64)) {
                                    if let Ok(iwi_bytes) = cat.providers[v.provider].read(&v.key) {
                                        std::fs::create_dir_all(&idir)?;
                                        let p = idir.join(&file_out);
                                        if imgexport::write_raw_dds(&p, &iwi_bytes).is_ok() {
                                            written.push(p);
                                            continue;
                                        }
                                    }
                                }
                            }
                        }

                        let mut loose_rgba = m.rgba.clone();
                        if is_normal {
                            imgexport::fix_normals_mode(&mut loose_rgba, opts.normal_fix, opts.normal_mode);
                        }
                        if is_spec && opts.texture_pack == TexturePackMode::SplitSpecGloss {
                            let (spec_rgb, gloss_rgba) = imgexport::split_spec_gloss(&loose_rgba);
                            loose_rgba = spec_rgb;
                            let gloss_name = format!("{}_gloss", name.trim_start_matches(','));
                            raw_files.insert(ExportModel::image_file_ext(&gloss_name, ext), imgexport::encode_rgba(&gloss_rgba, m.width, m.height, opts.image_format)?);
                        } else if is_spec && opts.texture_pack == TexturePackMode::PbrMetRough {
                            let (rough_rgba, metal_rgba) = imgexport::spec_gloss_to_pbr(&loose_rgba);
                            let stem = name.trim_start_matches(',');
                            raw_files.insert(ExportModel::image_file_ext(&format!("{stem}_roughness"), ext), imgexport::encode_rgba(&rough_rgba, m.width, m.height, opts.image_format)?);
                            raw_files.insert(ExportModel::image_file_ext(&format!("{stem}_metallic"), ext), imgexport::encode_rgba(&metal_rgba, m.width, m.height, opts.image_format)?);
                        }
                        raw_files.insert(file_out, imgexport::encode_rgba(&loose_rgba, m.width, m.height, opts.image_format)?);
                    }
                    Err(_) => missing.push(name),
                }
            }
        } else {
            missing.extend(model.image_names());
        }
        if opts.texture_pack != TexturePackMode::Raw {
            for mat in &mut model.materials {
                if mat.textures.gloss.is_none() {
                    if let Some(sp) = &mat.textures.spec {
                        let stem = sp.trim_start_matches(',');
                        mat.textures.gloss = Some(match opts.texture_pack {
                            TexturePackMode::SplitSpecGloss => format!("{stem}_gloss"),
                            TexturePackMode::PbrMetRough => format!("{stem}_roughness"),
                            TexturePackMode::Raw => unreachable!(),
                        });
                    }
                }
            }
        }
        if !raw_files.is_empty() {
            let idir = dir.join("images");
            std::fs::create_dir_all(&idir)?;
            for (file, bytes) in &raw_files {
                let p = idir.join(file);
                std::fs::write(&p, bytes)?;
                written.push(p);
            }
        }
    }
    let mut put = |name: String, bytes: Vec<u8>| -> anyhow::Result<()> {
        let p = xdir.join(name);
        std::fs::write(&p, bytes).with_context(|| p.display().to_string())?;
        written.push(p);
        Ok(())
    };
    if opts.formats.glb {
        put(format!("{base}.glb"), gltf::write_glb(&model, opts.scale_inches(), &embedded, anims))?;
    }
    if opts.formats.obj {
        let (obj, mtl) = obj::write(&model, &format!("{base}.mtl"), opts.scale_inches());
        put(format!("{base}.obj"), obj.into_bytes())?;
        put(format!("{base}.mtl"), mtl.into_bytes())?;
    }
    if opts.formats.xmodel_export {
        put(format!("{base}.XMODEL_EXPORT"), xmodel_export::write(&model, opts.scale_inches()).into_bytes())?;
    }
    if opts.formats.semodel {
        put(format!("{base}.semodel"), semodel::from_export_with_ext(&model, 2.54 * opts.scale_centimeters(), ext).write())?;
    }
    if opts.formats.cast {
        let converted: Vec<seanim::SeAnim> = anims
            .iter()
            .map(|a| {
                let mut c = seanim::from_animation(a, Some(&model), 2.54 * opts.scale_centimeters());
                if opts.bake {
                    seanim::bake(&mut c);
                }
                c
            })
            .collect();
        let bundled = if opts.formats.separate_cast_anims { &[][..] } else { &converted[..] };
        put(format!("{base}.cast"), cast::write_with_ext(&model, bundled, 2.54 * opts.scale_centimeters(), ext))?;
        drop(put);
        if opts.formats.separate_cast_anims && !converted.is_empty() {
            let adir = dir.join("xanim");
            std::fs::create_dir_all(&adir)?;
            for (a, c) in anims.iter().zip(&converted) {
                let p = adir.join(format!("{}.cast", safe(&a.name)));
                std::fs::write(&p, cast::write_animation(c))?;
                written.push(p);
            }
        }
    } else {
        drop(put);
        if opts.formats.separate_cast_anims && !anims.is_empty() {
            let adir = dir.join("xanim");
            std::fs::create_dir_all(&adir)?;
            for a in anims {
                let mut c = seanim::from_animation(a, Some(&model), 2.54 * opts.scale_centimeters());
                if opts.bake {
                    seanim::bake(&mut c);
                }
                let p = adir.join(format!("{}.cast", safe(&a.name)));
                std::fs::write(&p, cast::write_animation(&c))?;
                written.push(p);
            }
        }
    }
    if opts.formats.seanim && !anims.is_empty() {
        let adir = dir.join("xanim");
        std::fs::create_dir_all(&adir)?;
        for a in anims {
            let p = adir.join(format!("{}.seanim", safe(&a.name)));
            let mut c = seanim::from_animation(a, Some(&model), 2.54 * opts.scale_centimeters());
            if opts.bake {
                seanim::bake(&mut c);
            }
            std::fs::write(&p, c.write())?;
            written.push(p);
        }
    }
    if opts.formats.xanim_export && !anims.is_empty() {
        let adir = dir.join("xanim");
        std::fs::create_dir_all(&adir)?;
        for a in anims {
            let p = adir.join(format!("{}.XANIM_EXPORT", safe(&a.name)));
            std::fs::write(&p, xanim_export::write(a, Some(&model), opts.scale_inches()))?;
            written.push(p);
        }
    }
    Ok((written, missing))
}

#[cfg(test)]
mod scale_tests {
    use super::*;

    #[test]
    fn units_give_the_same_size_in_every_writer() {
        // a metre is 39.37 inches: the inch writers get 0.0254, the centimetre ones (which multiply by 2.54) get 0.01
        let o = Options { unit: Unit::Meters, ..Default::default() };
        assert!((o.scale_inches() - 0.0254).abs() < 1e-6);
        assert!((2.54 * o.scale_centimeters() - 0.0254).abs() < 1e-6);
        let o = Options { unit: Unit::Centimeters, scale: 2.0, ..Default::default() };
        assert!((o.scale_inches() - 5.08).abs() < 1e-5 && (2.54 * o.scale_centimeters() - 5.08).abs() < 1e-5);
        // the default keeps every format as it was
        let o = Options::default();
        assert_eq!((o.scale_inches(), o.scale_centimeters()), (1.0, 1.0));
    }
}
