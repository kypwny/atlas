//! Spatial audio emitter preview for the Map Editor viewport.
//!
//! Extracts ambient/trigger sound emitters from a [`MapSource`] and computes
//! camera-relative distance attenuation with a mute/enable toggle. Degrades cleanly
//! when audio assets or devices are unavailable.

use crate::zone::mapsrc::MapSource;
use crate::zone::spatial::parse_origin;
use glam::Vec3;

/// Distance attenuation curve for previewing ambient/trigger sound emitters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Falloff {
    #[default]
    Linear,
    InverseSquare,
}

/// One sound emitter extracted from a map entity.
#[derive(Clone, Debug, PartialEq)]
pub struct SoundEmitter {
    pub entity_index: usize,
    pub alias: String,
    pub origin: Vec3,
    pub min_radius: f32,
    pub max_radius: f32,
    pub base_volume: f32,
    pub looping: bool,
}

impl SoundEmitter {
    /// Computes attenuated gain in `0.0..=1.0` for a listener at `listener_pos`.
    pub fn attenuation(&self, listener_pos: Vec3, falloff: Falloff) -> f32 {
        let dist = self.origin.distance(listener_pos);
        if dist <= self.min_radius {
            return self.base_volume.clamp(0.0, 1.0);
        }
        if dist >= self.max_radius || self.max_radius <= self.min_radius {
            return 0.0;
        }
        let t = (dist - self.min_radius) / (self.max_radius - self.min_radius);
        let factor = match falloff {
            Falloff::Linear => 1.0 - t,
            Falloff::InverseSquare => (1.0 - t) * (1.0 - t),
        };
        (self.base_volume * factor).clamp(0.0, 1.0)
    }
}

/// Extracts ambient and trigger-linked sound emitters from `map`.
pub fn collect_emitters(map: &MapSource) -> Vec<SoundEmitter> {
    let mut out = Vec::new();
    for (i, e) in map.entities.iter().enumerate() {
        let alias = e
            .get("sound")
            .or_else(|| e.get("noise"))
            .or_else(|| e.get("ambient"))
            .or_else(|| e.get("script_sound"));
        let Some(alias) = alias.map(str::trim).filter(|s| !s.is_empty()) else { continue };
        let Some(origin) = parse_origin(e) else { continue };
        let class = e.get("classname").unwrap_or("").to_ascii_lowercase();
        let max_radius = e
            .get("radius")
            .or_else(|| e.get("dist_max"))
            .and_then(|s| s.parse::<f32>().ok())
            .filter(|v| *v > 0.0)
            .unwrap_or(1024.0);
        let min_radius = e
            .get("dist_min")
            .and_then(|s| s.parse::<f32>().ok())
            .filter(|v| *v >= 0.0)
            .unwrap_or(64.0)
            .min(max_radius);
        let base_volume = e
            .get("volume")
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(1.0)
            .clamp(0.0, 1.0);
        let looping = class.contains("ambient") || e.get("looping").is_some_and(|v| v == "1");
        out.push(SoundEmitter {
            entity_index: i,
            alias: alias.to_string(),
            origin,
            min_radius,
            max_radius,
            base_volume,
            looping,
        });
    }
    out
}

/// Stateful controller for spatial audio preview inside the Map Editor.
#[derive(Clone, Debug)]
pub struct SpatialAudioPreview {
    pub enabled: bool,
    pub falloff: Falloff,
    pub emitters: Vec<SoundEmitter>,
    pub missing_aliases: Vec<String>,
}

impl Default for SpatialAudioPreview {
    fn default() -> Self {
        Self {
            enabled: false,
            falloff: Falloff::Linear,
            emitters: Vec::new(),
            missing_aliases: Vec::new(),
        }
    }
}

impl SpatialAudioPreview {
    pub fn load_from_map(&mut self, map: &MapSource) {
        self.emitters = collect_emitters(map);
        self.missing_aliases.clear();
    }

    /// Returns `(emitter_index, alias, gain)` for all audible emitters at `listener_pos`, sorted loudest first.
    pub fn audible(&self, listener_pos: Vec3) -> Vec<(usize, &str, f32)> {
        if !self.enabled {
            return Vec::new();
        }
        let mut out: Vec<(usize, &str, f32)> = self
            .emitters
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                let gain = e.attenuation(listener_pos, self.falloff);
                (gain > 0.01).then_some((i, e.alias.as_str(), gain))
            })
            .collect();
        out.sort_by(|a, b| b.2.total_cmp(&a.2));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zone::mapsrc::Entity;

    fn ent(pairs: &[(&str, &str)]) -> Entity {
        Entity { keys: pairs.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect() }
    }

    #[test]
    fn attenuation_clamps_inside_min_and_outside_max() {
        let e = SoundEmitter {
            entity_index: 0,
            alias: "amb_wind".into(),
            origin: Vec3::ZERO,
            min_radius: 100.0,
            max_radius: 500.0,
            base_volume: 1.0,
            looping: true,
        };
        assert!((e.attenuation(Vec3::new(50.0, 0.0, 0.0), Falloff::Linear) - 1.0).abs() < 1e-5);
        assert!((e.attenuation(Vec3::new(300.0, 0.0, 0.0), Falloff::Linear) - 0.5).abs() < 1e-5);
        assert!((e.attenuation(Vec3::new(300.0, 0.0, 0.0), Falloff::InverseSquare) - 0.25).abs() < 1e-5);
        assert_eq!(e.attenuation(Vec3::new(600.0, 0.0, 0.0), Falloff::Linear), 0.0);
    }

    #[test]
    fn collect_emitters_and_audible_respect_mute_toggle() {
        let mut map = MapSource::default();
        map.entities = vec![
            ent(&[("classname", "ambient_sound"), ("origin", "0 0 0"), ("sound", "wind"), ("radius", "500")]),
            ent(&[("classname", "trigger_use"), ("origin", "2000 0 0"), ("noise", "click")]),
        ];
        let mut pv = SpatialAudioPreview::default();
        pv.load_from_map(&map);
        assert_eq!(pv.emitters.len(), 2);
        assert!(pv.audible(Vec3::ZERO).is_empty());
        pv.enabled = true;
        let aud = pv.audible(Vec3::new(100.0, 0.0, 0.0));
        assert_eq!(aud.len(), 1);
        assert_eq!(aud[0].1, "wind");
    }
}
