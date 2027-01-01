//! Live in-map particle FX loader and simulator (`createfx` GSC + `MapEnts` + `FxEffectDef`).
//!
//! Loads a map fastfile's [`crate::fx::Library`] (plus companion `common_mp.ff` / `common.ff`),
//! extracts placed looping/oneshot ambient FX emitters from `maps/createfx/<map>_fx.gsc`,
//! `maps/mp/<map>_fx.gsc`, and `MapEnts` entity keys, and ticks a [`crate::fx::sim::Player`]
//! so maps render live fire, smoke, dust, sparks, mist, and ambient effects in the 3D viewport.

use crate::fx::def::Library;
use crate::fx::sim::{Frame, Player};
use crate::fx::view;
use crate::viewer::{Camera, FxBatch};
use crate::zone::{Zone, export as zexport, fastfile};
use glam::{Mat3, Vec3};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

/// One placed FX emitter inside a map.
#[derive(Clone, Debug)]
pub struct MapFxPlacement {
    /// Resolved `FxEffectDef` name inside [`Library`] (without leading `fx/` or `.efx`).
    pub effect: String,
    pub origin: [f32; 3],
    /// `(pitch, yaw, roll)` in degrees (`createfx` convention: `(270, 0, 0)` points straight up `+Z`).
    pub angles_deg: [f32; 3],
}

/// Loaded map FX bundle ready for live simulation in `MapView`.
pub struct MapFxRuntime {
    pub library: Arc<Library>,
    pub placements: Vec<MapFxPlacement>,
    pub player: Player,
    pub wanted_images: Vec<String>,
    last_tick: Option<std::time::Instant>,
}

impl MapFxRuntime {
    /// Builds a live [`MapFxRuntime`] from a loaded `Library` and extracted placements.
    #[must_use]
    pub fn new(library: Library, placements: Vec<MapFxPlacement>) -> Option<Self> {
        if library.effects.is_empty() || placements.is_empty() {
            return None;
        }
        let mut wanted = Vec::new();
        let mut seen_img = std::collections::HashSet::new();
        for pl in &placements {
            for img in library.images_for(&pl.effect) {
                let k = img.to_ascii_lowercase();
                if seen_img.insert(k.clone()) {
                    wanted.push(k);
                }
            }
        }
        let lib = Arc::new(library);
        let mut player = Player::new(Arc::clone(&lib));
        player.options.children = true;
        spawn_all_placements(&mut player, &placements);
        // Pre-warm 1.5 seconds so ambient smoke/fire/fog is immediately visible on frame 1.
        for _ in 0..15 {
            player.update(100.0);
        }
        Some(Self {
            library: lib,
            placements,
            player,
            wanted_images: wanted,
            last_tick: None,
        })
    }

    /// Resets and respawns all map FX emitters.
    pub fn restart(&mut self) {
        self.player.reset();
        spawn_all_placements(&mut self.player, &self.placements);
        self.last_tick = None;
    }

    /// Advances simulation time and produces world-space [`FxBatch`]es oriented toward `camera`.
    pub fn step_and_draw(&mut self, camera: &Camera, paused: bool) -> Vec<FxBatch> {
        let now = std::time::Instant::now();
        let dt_ms = match self.last_tick {
            Some(prev) if !paused => (now - prev).as_secs_f64() * 1000.0,
            _ => 0.0,
        };
        self.last_tick = Some(now);
        if dt_ms > 0.0 {
            self.player.update(dt_ms.min(100.0));
            // Keep one-shot `createOneshotEffect` ambient emitters alive if everything finished.
            if !self.player.active() {
                spawn_all_placements(&mut self.player, &self.placements);
            }
        }
        let (eye, right, up) = camera.eye_axes();
        let list = self.player.draw(eye, right, up);
        view::batches(&list, right, up)
    }
}

fn spawn_all_placements(player: &mut Player, placements: &[MapFxPlacement]) {
    // Cap concurrent emitters at 360 (`Player`'s `MAX_INSTANCES` is 400) evenly sampled across the map.
    let stride = (placements.len() / 360).max(1);
    for (idx, pl) in placements.iter().enumerate() {
        if idx % stride != 0 {
            continue;
        }
        let frame = frame_from_angles_deg(Vec3::from(pl.origin), pl.angles_deg);
        let _ = player.spawn_named(&pl.effect, frame);
    }
}

fn frame_from_angles_deg(origin: Vec3, deg: [f32; 3]) -> Frame {
    let (sp, cp) = deg[0].to_radians().sin_cos();
    let (sy, cy) = deg[1].to_radians().sin_cos();
    let (sr, cr) = deg[2].to_radians().sin_cos();
    let forward = Vec3::new(cp * cy, cp * sy, -sp);
    let right = Vec3::new(
        -sr * sp * cy + cr * sy,
        -sr * sp * sy - cr * cy,
        -sr * cp,
    );
    let up = Vec3::new(cr * sp * cy + sr * sy, cr * sp * sy - sr * cy, cr * cp);
    Frame {
        origin,
        axis: Mat3::from_cols(forward, -right, up),
    }
}

/// Loads [`MapFxRuntime`] for `map_zone_path` beneath `root` on a background thread.
/// Never fails map loading if a zone carries no effects or no `createfx` placements.
#[must_use]
pub fn load_for_map(map_zone_path: &Path, root: &Path) -> Option<MapFxRuntime> {
    let peek = fastfile::peek(map_zone_path).ok()?;
    if !crate::fx::def::can_read_zone(&peek) {
        return None;
    }
    let key = zexport::find_key(root).ok();
    let mut lib = Library::default();
    let _ = lib.read_zone_any(map_zone_path, key.as_ref()).ok()?;

    // Load companion `common_mp.ff` / `common.ff` for child/runner effects referenced by map FX.
    if let Some(parent) = map_zone_path.parent() {
        for cname in ["common_mp.ff", "common.ff"] {
            let cand = parent.join(cname);
            if cand != map_zone_path && cand.is_file() {
                let _ = lib.read_zone_any(&cand, key.as_ref());
                break;
            }
        }
    }
    if lib.effects.is_empty() {
        return None;
    }

    let rawfiles = collect_map_rawfiles(map_zone_path, root, &peek, key.as_ref());
    let mut fxid_map: HashMap<String, String> = HashMap::new();
    let mut raw_placements: Vec<(String, [f32; 3], [f32; 3])> = Vec::new();

    for (rf_name, text) in &rawfiles {
        let lower = rf_name.replace('\\', "/").to_ascii_lowercase();
        if lower.ends_with(".gsc") || lower.ends_with(".csc") {
            parse_effect_aliases(text, &mut fxid_map);
            if lower.contains("createfx") || lower.ends_with("_fx.gsc") || lower.ends_with("_fx.csc") {
                parse_createfx_placements(text, &mut raw_placements);
            }
        } else if rf_name == "__map_ents__" {
            parse_mapents_fx(text, &lib, &mut raw_placements);
        }
    }

    let mut resolved = Vec::new();
    for (fxid, origin, angles_deg) in raw_placements {
        if let Some(effect_name) = resolve_effect_name(&fxid, &fxid_map, &lib) {
            resolved.push(MapFxPlacement {
                effect: effect_name,
                origin,
                angles_deg,
            });
        }
    }

    MapFxRuntime::new(lib, resolved)
}

fn resolve_effect_name(
    fxid: &str,
    aliases: &HashMap<String, String>,
    lib: &Library,
) -> Option<String> {
    let key = fxid.trim().to_ascii_lowercase();
    let clean = |s: &str| -> String {
        let norm = s.trim().replace('\\', "/");
        let s1 = norm.strip_prefix("fx/").unwrap_or(&norm);
        s1.strip_suffix(".efx").unwrap_or(s1).to_string()
    };
    if let Some(mapped) = aliases.get(&key) {
        let cand = clean(mapped);
        if lib.get(&cand).is_some() {
            return Some(cand);
        }
    }
    let direct = clean(fxid);
    if lib.get(&direct).is_some() {
        return Some(direct);
    }
    // Suffix match (e.g. `fxid = "firelp_med_pm"` matching `"fire/firelp_med_pm"` in `lib`).
    let tail = format!("/{key}");
    lib.effects
        .values()
        .find(|e| {
            let en = e.name.to_ascii_lowercase();
            en == key || en.ends_with(&tail)
        })
        .map(|e| e.name.clone())
}

pub(crate) fn collect_map_rawfiles(
    map_zone_path: &Path,
    root: &Path,
    peek: &fastfile::Peek,
    key: Option<&fastfile::ArchiveKey>,
) -> Vec<(String, String)> {
    use crate::zone::schema_walk::{Game, ZoneImage, walk_with};
    let mut out = Vec::new();
    let game = match (peek.family, peek.version) {
        (fastfile::Family::Iw, 5) => Some(Game::Iw3),
        (fastfile::Family::Iw, fastfile::VERSION_T4) => Some(Game::T4),
        (fastfile::Family::Iw, 276) => Some(Game::Iw4),
        (fastfile::Family::Iw, fastfile::VERSION_T5) => Some(Game::T5),
        (fastfile::Family::Iw, 1) => Some(Game::Iw5),
        (fastfile::Family::Treyarch, fastfile::VERSION_BO2) => Some(Game::T6),
        _ => None,
    };

    if let Some(g) = game {
        if let Ok(zone) = ZoneImage::open_shared(g, map_zone_path) {
            let mut ents = Vec::new();
            let mut hook = |v: &crate::zone::schema_walk::View<'_, '_>, ty: &str, hdr: u32, _id: u32| {
                if ty == "MapEnts"
                    && let Some(off) = v.member("MapEnts", "entityString")
                    && let Some(s) = v.ptr(hdr + off).and_then(|p| v.cstr(p))
                {
                    ents.push(("__map_ents__".to_string(), s));
                } else if ty == "ScriptParseTree" && g == Game::T6 {
                    // Extract printable string literals & createfx vec3 placements from BO2 ScriptParseTree blobs.
                    let (Some(noff), Some(loff), Some(boff)) = (
                        v.member("ScriptParseTree", "name"),
                        v.member("ScriptParseTree", "len"),
                        v.member("ScriptParseTree", "buffer"),
                    ) else {
                        return;
                    };
                    let Some(name) = v.ptr(hdr + noff).and_then(|p| v.cstr(p)) else { return };
                    let nl = name.to_ascii_lowercase();
                    if !(nl.contains("_fx") || nl.contains("createfx")) {
                        return;
                    }
                    let len = v.u32(hdr + loff).unwrap_or(0) as usize;
                    if let Some(ptr) = v.ptr(hdr + boff)
                        && let Some(bytes) = v.bytes(ptr, len.min(4 << 20))
                        && let Some(synth) = extract_t6_createfx_script(bytes)
                    {
                        ents.push((name, synth));
                    }
                }
            };
            let rep = walk_with(g, &zone, Some(&mut hook));
            for (name, bytes) in rep.data.rawfiles {
                if let Ok(text) = String::from_utf8(bytes) {
                    out.push((name, text));
                }
            }
            out.extend(ents);
        }
    } else if let Some(k) = key
        && let Ok(z) = Zone::open_shared(map_zone_path, k)
        && let Ok(mut r) = crate::zone::replay::Replay::new(&z)
    {
        for i in 0..z.assets.len() {
            let _ = r.replay_asset(&z, i);
        }
        for dr in r.rec.data {
            if let crate::zone::replay::DataRec::RawFile {
                name: Some(n),
                compressed,
                length,
                bytes,
            } = dr
            {
                let raw = if compressed {
                    use std::io::Read;
                    let mut dec = Vec::with_capacity(length);
                    if flate2::read::ZlibDecoder::new(&bytes[..])
                        .read_to_end(&mut dec)
                        .is_err()
                    {
                        continue;
                    }
                    dec
                } else {
                    bytes[..length.min(bytes.len())].to_vec()
                };
                if let Ok(text) = String::from_utf8(raw) {
                    out.push((n, text));
                }
            }
        }
        for &(_, at, n) in &r.rec.map_ents {
            if n > 1 && at + n <= z.data.len() {
                let text = String::from_utf8_lossy(&z.data[at..at + n - 1]).into_owned();
                out.push(("__map_ents__".to_string(), text));
            }
        }
    }

    // Also check loose `raw/maps/...` under `root` for modders' custom `_fx.gsc` overrides.
    if let Some(stem) = map_zone_path.file_stem().and_then(|s| s.to_str()) {
        for rel in [
            format!("raw/maps/mp/{stem}_fx.gsc"),
            format!("raw/maps/createfx/{stem}_fx.gsc"),
            format!("raw/maps/{stem}_fx.gsc"),
        ] {
            if let Some(p) = crate::platform::resolve_case_insensitive(root, &rel)
                && let Ok(text) = std::fs::read_to_string(&p)
            {
                out.push((rel, text));
            }
        }
    }
    out
}

/// Parses `level._effect["<fxid>"] = loadfx("<path>");` lines from GSC scripts.
pub fn parse_effect_aliases(script: &str, out: &mut HashMap<String, String>) {
    for raw_line in script.lines() {
        let line = raw_line.split("//").next().unwrap_or("").trim();
        let lower = line.to_ascii_lowercase();
        let Some(ef_pos) = lower.find("_effect") else {
            continue;
        };
        let Some(lfx_pos) = lower.find("loadfx") else {
            continue;
        };
        if lfx_pos <= ef_pos {
            continue;
        }
        let lhs = &line[ef_pos..lfx_pos];
        let rhs = &line[lfx_pos..];
        if let (Some(fxid), Some(path)) = (first_quoted(lhs), first_quoted(rhs))
            && !fxid.is_empty()
            && !path.is_empty()
        {
            out.insert(fxid.to_ascii_lowercase(), path);
        }
    }
}

/// Parses `createOneshotEffect` / `createLoopEffect` blocks from CoD `createfx` GSC files.
pub fn parse_createfx_placements(script: &str, out: &mut Vec<(String, [f32; 3], [f32; 3])>) {
    let mut cur_fxid: Option<String> = None;
    let mut cur_origin: Option<[f32; 3]> = None;
    let mut cur_angles = [270.0f32, 0.0, 0.0];

    let flush = |fxid: &mut Option<String>,
                 orig: &mut Option<[f32; 3]>,
                 ang: &mut [f32; 3],
                 dst: &mut Vec<(String, [f32; 3], [f32; 3])>| {
        if let (Some(id), Some(o)) = (fxid.take(), orig.take()) {
            dst.push((id, o, *ang));
        }
        *fxid = None;
        *orig = None;
        *ang = [270.0, 0.0, 0.0];
    };

    for raw_line in script.lines() {
        let line = raw_line.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        let is_exploder = lower.contains("createexploder");
        let is_sound = lower.contains("createsound") || lower.contains("createloopsound");
        if lower.contains("createoneshoteffect")
            || lower.contains("createloopeffect")
            || is_exploder
            || is_sound
        {
            flush(&mut cur_fxid, &mut cur_origin, &mut cur_angles, out);
            if !is_exploder && !is_sound {
                cur_fxid = first_quoted(line);
            }
            continue;
        }
        if lower.contains(".v[") || lower.contains(".v [") {
            let Some(key) = first_quoted(line) else {
                continue;
            };
            let Some((_, rhs)) = line.split_once('=') else {
                continue;
            };
            match key.to_ascii_lowercase().as_str() {
                "origin" => cur_origin = parse_paren_vec3(rhs),
                "angles" => {
                    if let Some(a) = parse_paren_vec3(rhs) {
                        cur_angles = a;
                    }
                }
                "fxid" => {
                    if let Some(id) = first_quoted(rhs) {
                        cur_fxid = Some(id);
                    }
                }
                _ => {}
            }
        }
    }
    flush(&mut cur_fxid, &mut cur_origin, &mut cur_angles, out);
}

fn parse_mapents_fx(
    entity_string: &str,
    lib: &Library,
    out: &mut Vec<(String, [f32; 3], [f32; 3])>,
) {
    for block in entity_string.split('}') {
        let Some(start) = block.find('{') else {
            continue;
        };
        let mut origin: Option<[f32; 3]> = None;
        let mut angles = [270.0f32, 0.0, 0.0];
        let mut fx_name: Option<String> = None;
        for raw in block[start + 1..].lines() {
            let line = raw.trim();
            if !line.starts_with('"') {
                continue;
            }
            let mut parts = line.split('"');
            let _ = parts.next();
            let Some(k) = parts.next() else { continue };
            let _ = parts.next();
            let Some(val) = parts.next() else { continue };
            match k.to_ascii_lowercase().as_str() {
                "origin" => {
                    let mut it = val.split_whitespace().filter_map(|t| t.parse::<f32>().ok());
                    if let (Some(x), Some(y), Some(z)) = (it.next(), it.next(), it.next()) {
                        origin = Some([x, y, z]);
                    }
                }
                "angles" => {
                    let mut it = val.split_whitespace().filter_map(|t| t.parse::<f32>().ok());
                    if let (Some(p), Some(y), Some(r)) = (it.next(), it.next(), it.next()) {
                        angles = [p, y, r];
                    }
                }
                "script_fxid" | "fx" | "effect" => {
                    if !val.trim().is_empty() {
                        fx_name = Some(val.trim().to_string());
                    }
                }
                "targetname" if fx_name.is_none() => {
                    if lib.get(val.trim()).is_some() {
                        fx_name = Some(val.trim().to_string());
                    }
                }
                _ => {}
            }
        }
        if let (Some(fx), Some(orig)) = (fx_name, origin) {
            out.push((fx, orig, angles));
        }
    }
}

/// Extracts `level._effect[fxid] = loadfx(path)` string pairs from a BO2 `GSC\x80` bytecode blob when present.
fn extract_t6_createfx_script(blob: &[u8]) -> Option<String> {
    if blob.len() < 64 || &blob[..4] != b"GSC\x80" {
        return None;
    }
    // Extract null-terminated printable ASCII strings from the string table section of the T6 GSC blob.
    let mut strings = Vec::new();
    let mut i = 64usize;
    while i < blob.len() {
        let start = i;
        while let Some(&b) = blob.get(i) {
            if (0x20..=0x7E).contains(&b) {
                i += 1;
            } else {
                break;
            }
        }
        if i > start + 2 && blob.get(i) == Some(&0) {
            if let Ok(s) = std::str::from_utf8(&blob[start..i]) {
                strings.push(s);
            }
            i += 1;
        } else {
            i += 1;
        }
    }
    // Pair `fx/...` paths with adjacent short identifiers for alias resolution.
    let mut synth = String::new();
    for w in strings.windows(2) {
        if (w[1].contains('/') && !w[0].contains('/')) && !w[0].starts_with("maps") {
            use std::fmt::Write;
            let _ = writeln!(
                synth,
                "level._effect[\"{}\"] = loadfx(\"{}\");",
                w[0], w[1]
            );
        }
    }
    (!synth.is_empty()).then_some(synth)
}

fn first_quoted(s: &str) -> Option<String> {
    let a = s.find('"')?;
    let rest = &s[a + 1..];
    let b = rest.find('"')?;
    Some(rest[..b].to_string())
}

fn parse_paren_vec3(s: &str) -> Option<[f32; 3]> {
    let a = s.find('(')?;
    let rest = &s[a + 1..];
    let b = rest.find(')')?;
    let mut nums = rest[..b]
        .split(',')
        .filter_map(|t| t.trim().parse::<f32>().ok());
    let (x, y, z) = (nums.next()?, nums.next()?, nums.next()?);
    (x.is_finite() && y.is_finite() && z.is_finite()).then_some([x, y, z])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cod_fx_aliases_and_createfx_blocks() {
        let fx_gsc = r#"
main() {
    level._effect[ "firelp_med_pm" ] = loadfx( "fire/firelp_med_pm" );
    level._effect["amb_dust_default"] = loadfx("dust/amb_dust_default");
}
"#;
        let createfx_gsc = r#"
main() {
    ent = maps\mp\_utility::createOneshotEffect( "firelp_med_pm" );
    ent.v[ "origin" ] = ( 120.5, -450.25, 32.0 );
    ent.v[ "angles" ] = ( 270, 0, 0 );
    ent.v[ "fxid" ] = "firelp_med_pm";
    ent.v[ "delay" ] = -15;

    ent = maps\mp\_utility::createLoopEffect( "amb_dust_default" );
    ent.v[ "origin" ] = ( -10, 20, 100 );
}
"#;
        let mut aliases = HashMap::new();
        parse_effect_aliases(fx_gsc, &mut aliases);
        assert_eq!(
            aliases.get("firelp_med_pm").map(String::as_str),
            Some("fire/firelp_med_pm")
        );
        assert_eq!(
            aliases.get("amb_dust_default").map(String::as_str),
            Some("dust/amb_dust_default")
        );

        let mut placements = Vec::new();
        parse_createfx_placements(createfx_gsc, &mut placements);
        assert_eq!(placements.len(), 2);
        assert_eq!(placements[0].0, "firelp_med_pm");
        assert_eq!(placements[0].1, [120.5, -450.25, 32.0]);
        assert_eq!(placements[1].0, "amb_dust_default");
        assert_eq!(placements[1].1, [-10.0, 20.0, 100.0]);
    }
}
