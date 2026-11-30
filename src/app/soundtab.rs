//! The Sounds tab: the loaded sounds of one zone (Call of Duty 4, Modern Warfare 2, Modern Warfare 3), listed, played and
//! exported as WAV. They are read from the zone file, so no game has to be running.

use super::App;
use crate::log;
use crate::query::Query;
use crate::settings::{self, ReactivePalette, SoundVisual, SoundVisualMode};
use crate::sound::{self, Sound};
use crate::soundview::{self, View};
use crate::zone::{export as zexport, fastfile};
use eframe::egui::{self, Color32, ColorImage, Sense, Stroke, StrokeKind, TextureHandle};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Done {
    Exported,
    Failed,
}

/// Playback through the default output device, opened when the first sound plays.
#[derive(Default)]
struct Audio {
    sink: Option<rodio::MixerDeviceSink>,
    player: Option<rodio::Player>,
    started: Option<Instant>,
    error: Option<String>,
}

#[derive(Default)]
struct PlayFx {
    /// Last-seen playhead fraction (0..=1) while playing, kept across stop so the fade stays at the head.
    last_t01: Option<f32>,
    /// `(stop_t01, stopped_at)` recorded when playback stops or finishes.
    stop_at: Option<(f32, Instant)>,
    /// Whether audio was playing on the previous frame (for stop/end transition detection).
    was_playing: bool,
    /// Last painted frame timestamp (for frame-rate independent decay & colour smoothing).
    last_frame: Option<Instant>,
    /// Smoothed reactive RGB so rapid transients glide smoothly.
    reactive_rgb: Option<[f32; 3]>,
    /// Smoothed live VU level (0..1) and falling peak cap `(level, hold_timer_s)` for the right-edge meter.
    vu_level: f32,
    vu_peak: (f32, f32),
    /// Smoothed 64-band live EQ bars (dB) and falling peak caps `(dB, hold_timer_s)` for `Spectrum`.
    eq_bars: Vec<f32>,
    eq_peaks: Vec<(f32, f32)>,
}

impl Audio {
    fn play(&mut self, s: &Sound) -> Result<(), String> {
        self.stop();
        let pcm = s.pcm16().ok_or_else(|| format!("{} is not played here; export it instead", s.format_name()))?;
        let ch = std::num::NonZeroU16::new(s.channels.max(1)).unwrap();
        let rate = std::num::NonZeroU32::new(s.rate.max(1)).ok_or("no sample rate")?;
        if self.sink.is_none() {
            let mut sink = rodio::DeviceSinkBuilder::open_default_sink().map_err(|e| format!("no audio output: {e}"))?;
            sink.log_on_drop(false);
            self.sink = Some(sink);
        }
        let samples: Vec<f32> = pcm.iter().map(|&v| v as f32 / 32768.0).collect();
        let player = rodio::Player::connect_new(self.sink.as_ref().unwrap().mixer());
        player.append(rodio::buffer::SamplesBuffer::new(ch, rate, samples));
        self.player = Some(player);
        self.started = Some(Instant::now());
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(p) = self.player.take() {
            p.stop();
        }
        self.started = None;
    }

    fn seek(&mut self, to: Duration) {
        if let Some(p) = &self.player {
            let _ = p.try_seek(to);
        }
    }

    fn playing(&self) -> bool {
        self.player.as_ref().is_some_and(|p| !p.empty() && !p.is_paused())
    }

    fn position(&self) -> Option<Duration> {
        self.player.as_ref().filter(|p| !p.empty()).map(|p| p.get_pos())
    }
}

#[derive(Default)]
pub(super) struct SoundState {
    zones: Vec<(String, PathBuf)>,
    for_root: Option<PathBuf>,
    zone: Option<usize>,
    sounds: Vec<Arc<Sound>>,
    filter: String,
    applied: Option<(String, usize)>,
    visible: Vec<usize>,
    selected: Option<usize>,
    pub(super) message: Option<String>,
    rx: Option<Receiver<Result<Vec<Sound>, String>>>,
    export_rx: Option<Receiver<(Vec<(String, Done)>, String)>>,
    audio: Audio,
    /// What was worked out about the selected sound: (sound index, figures and curves, the spectrogram as a texture).
    view: Option<(usize, Arc<View>, Option<TextureHandle>)>,
    /// Optional `ATLAS_SOUND_VISUAL` / `ATLAS_SOUND_MODE` overrides for screenshots without mutating saved settings.
    visual_override: Option<SoundVisual>,
    mode_override: Option<SoundVisualMode>,
    /// Glow scan, stop-tail fade, live VU/EQ smoothing, and colour smoothing state.
    fx: PlayFx,
    /// What an export did to each sound, by name.
    done: HashMap<String, Done>,
    /// Bumped whenever the list changes, so the filter runs again.
    generation: usize,
    /// `ATLAS_SOUND_ZONE=<end of the zone's path>`: the zone to open when the list is there (for screenshots).
    pending: Option<String>,
    switched: u8,
    switch_to: Option<usize>,
    /// Recent `live_curve` draws under the peak hold: `LIVE_TRAIL` ring of (bands, frames since shown).
    trail: Vec<(Vec<f32>, u32)>,
    /// Latched analyser peaks per band: (held dB, frames since beaten). Each holds its maximum for
    /// `analyser_hold_frames`, then falls toward the curve. `None` until the first Pro-Q paint sizes it.
    held: Option<Vec<(f32, u32)>>,
}

impl SoundState {
    pub(super) fn is_busy(&self) -> bool {
        self.rx.is_some() || self.export_rx.is_some()
    }
}

/// Number of animated EQ bars drawn in `Spectrum` view.
const LIVE_EQ_BARS: usize = 64;
/// Frames of live curve history drawn as a fading trail under the peak hold.
const LIVE_TRAIL: usize = 24;
/// Peak-hold fall speed (dB/s) once the hold timer expires.
const HOLD_FALL_DB_PER_S: f32 = 18.0;

fn clock(seconds: f32) -> String {
    let ms = (seconds * 1000.0).round() as u64;
    format!("{}:{:02}.{:03}", ms / 60000, ms / 1000 % 60, ms % 1000)
}

fn db_text(v: f32) -> String {
    if v.is_finite() { format!("{:.1} dB", v + 0.0).replace("-0.0", "0.0") } else { "-inf".to_string() }
}

fn spectrogram_image(v: &View) -> ColorImage {
    let (w, h) = (v.spec_cols, soundview::SPEC_BINS);
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let c = soundview::heat(v.spectrogram[x * h + (h - 1 - y)]);
            rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
    ColorImage::from_rgba_unmultiplied([w, h], &rgba)
}

impl App {
    fn load_sound_zones(&mut self) {
        let Some(root) = self.root.clone() else { return };
        if self.sounds.for_root.as_ref() == Some(&root) {
            return;
        }
        let mut zones: Vec<(String, PathBuf)> = zexport::survey_files(&root)
            .into_iter()
            .filter(|p| fastfile::peek(p).ok().and_then(|k| sound::game_of(&k)).is_some())
            .map(|p| {
                let rel = p.strip_prefix(&root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
                (rel, p)
            })
            .collect();
        zones.sort_by(|a, b| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()));
        let mode_override = crate::config::env_var("SOUND_MODE").ok().and_then(|s| SoundVisualMode::from_code(&s));
        let visual_override = crate::config::env_var("SOUND_VISUAL").ok().and_then(|s| SoundVisual::from_code(&s));
        self.sounds = SoundState { zones, for_root: Some(root), pending: crate::config::env_var("SOUND_ZONE").ok(), visual_override, mode_override, ..Default::default() };
    }

    fn start_sound_load(&mut self, zone: usize) {
        let Some((name, path)) = self.sounds.zones.get(zone).cloned() else { return };
        self.sounds.zone = Some(zone);
        self.sounds.sounds.clear();
        // the filtered list still holds indexes into the old sounds: drop it now, not at the next filter run
        self.sounds.visible.clear();
        self.sounds.applied = None;
        self.sounds.selected = None;
        self.sounds.view = None;
        self.sounds.audio.stop();
        self.sounds.generation += 1;
        self.sounds.message = Some(format!("Reading {name} …"));
        log::log(format!("sounds: reading {name}"));
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let r = sound::read_zone(&path).map_err(|e| format!("{e:#}"));
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.sounds.rx = Some(rx);
    }

    fn poll_sounds(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.sounds.rx {
            ctx.request_repaint_after(Duration::from_millis(200));
            if let Ok(r) = rx.try_recv() {
                self.sounds.rx = None;
                match r {
                    Ok(list) => {
                        let m = format!("{} sounds", list.len());
                        log::log(format!("sounds: {m}"));
                        self.sounds.message = Some(m);
                        self.sounds.sounds = list.into_iter().map(Arc::new).collect();
                        self.sounds.sounds.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
                        self.sounds.generation += 1;
                        // development aid: `ATLAS_SOUND_SWITCH=<zone>` opens a second zone once the first has loaded (for reproducing zone switches)
                        if let Some(next) = crate::config::env_var("SOUND_SWITCH").ok().filter(|_| self.sounds.pending.is_none() && self.sounds.switched == 0) {
                            self.sounds.switched = 1;
                            if let Some(i) = self.sounds.zones.iter().position(|z| z.0.to_ascii_lowercase().ends_with(&next.to_ascii_lowercase())) {
                                self.sounds.switch_to = Some(i);
                                return;
                            }
                        }
                        if self.capture.is_some() {
                            if let Some(i) = (0..self.sounds.sounds.len()).find(|&i| self.sounds.sounds[i].frames().is_some_and(|f| f > 2000)) {
                                self.select_sound(i, false);
                            }
                        }
                    }
                    Err(e) => {
                        log::log(format!("sounds: {e}"));
                        self.sounds.message = Some(e);
                    }
                }
            }
        }
        if let Some(rx) = &self.sounds.export_rx {
            if let Ok((marks, msg)) = rx.try_recv() {
                self.sounds.export_rx = None;
                for (n, d) in marks {
                    self.sounds.done.insert(n, d);
                }
                log::log(format!("sounds: {msg}"));
                self.sounds.message = Some(msg);
            }
        }
    }

    fn refilter_sounds(&mut self) {
        let key = (self.sounds.filter.clone(), self.sounds.generation);
        if self.sounds.applied.as_ref() == Some(&key) {
            return;
        }
        let q = Query::parse(&self.sounds.filter, sound::PROPERTIES);
        self.sounds.visible = (0..self.sounds.sounds.len())
            .filter(|&i| {
                let s = &self.sounds.sounds[i];
                q.matches(&s.name.to_lowercase(), |p| sound::property(s, p))
            })
            .collect();
        self.sounds.applied = Some(key);
    }

    fn select_sound(&mut self, i: usize, play: bool) {
        self.sounds.selected = Some(i);
        self.sounds.fx = PlayFx::default();
        self.sounds.trail.clear();
        self.sounds.held = None;
        if let Some(s) = self.sounds.sounds.get(i).cloned() {
            let view = s.pcm16().and_then(|p| soundview::analyse(&p, s.channels.max(1) as usize, s.rate)).map(Arc::new);
            self.sounds.view = view.map(|v| {
                let tex = self.ctx.load_texture("sound_spectrogram", spectrogram_image(&v), egui::TextureOptions::LINEAR);
                (i, v, Some(tex))
            });
            if play {
                self.play_sound(&s);
            }
        }
    }

    fn play_sound(&mut self, s: &Sound) {
        if let Err(e) = self.sounds.audio.play(s) {
            self.sounds.audio.error = Some(e);
        } else {
            self.sounds.audio.error = None;
        }
    }

    fn export_sounds(&mut self, which: Vec<usize>) {
        let Some(dir) = rfd::FileDialog::new().set_title("Folder for the sounds").pick_folder() else { return };
        let list: Vec<Arc<Sound>> = which.iter().filter_map(|&i| self.sounds.sounds.get(i).cloned()).collect();
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        self.sounds.message = Some(format!("Writing {} sounds …", list.len()));
        std::thread::spawn(move || {
            let mut marks = Vec::new();
            for s in &list {
                let r = sound::write_all(&[s.as_ref()], &dir);
                marks.push((s.name.clone(), if r.is_ok() { Done::Exported } else { Done::Failed }));
            }
            let failed = marks.iter().filter(|(_, d)| *d == Done::Failed).count();
            let msg = format!("{} sounds written to {}{}", list.len() - failed, dir.display(), if failed > 0 { format!(", {failed} failed") } else { String::new() });
            let _ = tx.send((marks, msg));
            ctx.request_repaint();
        });
        self.sounds.export_rx = Some(rx);
    }

    fn export_one_sound(&mut self, i: usize) {
        let Some(s) = self.sounds.sounds.get(i).cloned() else { return };
        let (ext, bytes) = s.export_bytes();
        let stem = s.name.rsplit(['/', '\\']).next().unwrap_or(&s.name).to_string();
        let Some(path) = rfd::FileDialog::new().set_file_name(format!("{stem}.{ext}")).add_filter(ext, &[ext]).save_file() else { return };
        let r = std::fs::write(&path, bytes);
        self.sounds.done.insert(s.name.clone(), if r.is_ok() { Done::Exported } else { Done::Failed });
        self.sounds.message = Some(match r {
            Ok(()) => format!("{} written", path.display()),
            Err(e) => format!("{}: {e}", path.display()),
        });
    }

    pub(super) fn sounds_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.load_sound_zones();
        self.poll_sounds(&ctx);
        if let Some(want) = self.sounds.pending.take() {
            let want = want.replace('\\', "/").to_ascii_lowercase();
            if let Some(i) = self.sounds.zones.iter().position(|z| z.0.to_ascii_lowercase().ends_with(&want)) {
                self.start_sound_load(i);
            }
        }
        self.refilter_sounds();
        // after the filter and before the rows, like a click on the zone box
        if let Some(i) = self.sounds.switch_to.take() {
            self.start_sound_load(i);
        }
        if self.root.is_none() {
            ui.centered_and_justified(|ui| {
                ui.label("Open a game folder first.");
            });
            return;
        }
        let busy = self.sounds.rx.is_some();
        ui.horizontal_wrapped(|ui| {
            let current = self.sounds.zone.and_then(|z| self.sounds.zones.get(z)).map_or("Choose a zone…".to_string(), |z| z.0.clone());
            let mut pick = None;
            egui::ComboBox::from_id_salt("sound_zone").width(280.0).selected_text(current).show_ui(ui, |ui| {
                for (i, (name, _)) in self.sounds.zones.iter().enumerate() {
                    if ui.selectable_label(self.sounds.zone == Some(i), name).clicked() {
                        pick = Some(i);
                    }
                }
            });
            if let Some(i) = pick {
                self.start_sound_load(i);
            }
            ui.weak(format!("{} zones with loaded sounds", self.sounds.zones.len()));
            ui.separator();
            let r = ui.add(egui::TextEdit::singleline(&mut self.sounds.filter).hint_text("filter…  length:>2  rate:44100  !name").desired_width(260.0));
            if self.focus_search {
                self.focus_search = false;
                r.request_focus();
            }
            ui.separator();
            let sel = self.sounds.selected;
            if ui.add_enabled(sel.is_some(), egui::Button::new("Export…")).on_hover_text("E").clicked() {
                if let Some(i) = sel {
                    self.export_one_sound(i);
                }
            }
            if ui.add_enabled(!self.sounds.visible.is_empty() && self.sounds.export_rx.is_none(), egui::Button::new(format!("Export {} shown…", self.sounds.visible.len()))).clicked() {
                self.export_sounds(self.sounds.visible.clone());
            }
            if busy {
                ui.spinner();
            }
        });
        ui.separator();

        // keys, unless a text box has the keyboard
        if !ctx.egui_wants_keyboard_input() {
            let (space, up, down, e, copy) = ctx.input(|i| (i.key_pressed(egui::Key::Space), i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::ArrowDown), i.key_pressed(egui::Key::E) && !i.modifiers.command, i.modifiers.command && i.key_pressed(egui::Key::C)));
            let pos = self.sounds.selected.and_then(|s| self.sounds.visible.iter().position(|&v| v == s));
            if down || up {
                let next = match (pos, down) {
                    (Some(p), true) => (p + 1).min(self.sounds.visible.len().saturating_sub(1)),
                    (Some(p), false) => p.saturating_sub(1),
                    (None, _) => 0,
                };
                if let Some(&i) = self.sounds.visible.get(next) {
                    self.select_sound(i, true);
                }
            }
            if space {
                if let Some(s) = self.sounds.selected.and_then(|i| self.sounds.sounds.get(i).cloned()) {
                    if self.sounds.audio.playing() {
                        self.sounds.audio.stop();
                    } else {
                        self.play_sound(&s);
                    }
                }
            }
            if e {
                if let Some(i) = self.sounds.selected {
                    self.export_one_sound(i);
                }
            }
            if copy {
                if let Some(s) = self.sounds.selected.and_then(|i| self.sounds.sounds.get(i)) {
                    ctx.copy_text(s.name.clone());
                }
            }
        }
        if self.sounds.audio.playing() {
            ctx.request_repaint_after(Duration::from_millis(16));
        }

        egui::Panel::right("sound_meta").resizable(true).default_size(330.0).show(ui, |ui| self.sound_details(ui));
        egui::Panel::bottom("sound_player").resizable(false).show(ui, |ui| self.sound_player(ui));
        let row_h = ui.text_style_height(&egui::TextStyle::Body) + 6.0;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, row_h, self.sounds.visible.len(), |ui, range| {
            for k in range {
                let Some(&i) = self.sounds.visible.get(k) else { continue };
                let Some(s) = self.sounds.sounds.get(i).cloned() else { continue };
                let mark = match self.sounds.done.get(&s.name) {
                    Some(Done::Exported) => "+",
                    Some(Done::Failed) => "!",
                    None => " ",
                };
                let len = s.seconds().map_or("?".to_string(), |l| format!("{l:.2}s"));
                let text = format!("{mark} {:<52} {:<11} {:>6} Hz {}ch {:>8}", s.name, s.format_name(), s.rate, s.channels, len);
                if ui.selectable_label(self.sounds.selected == Some(i), egui::RichText::new(text).monospace()).clicked() {
                    self.select_sound(i, true);
                }
            }
        });
    }

    /// The panel on the right: the header figures and what the analysis found.
    fn sound_details(&mut self, ui: &mut egui::Ui) {
        let Some(s) = self.sounds.selected.and_then(|i| self.sounds.sounds.get(i)).cloned() else {
            ui.weak("Select a sound.");
            return;
        };
        ui.add(egui::Label::new(egui::RichText::new(&s.name).strong()).wrap());
        ui.horizontal(|ui| {
            let playing = self.sounds.audio.playing();
            if ui.button(if playing { "Stop" } else { "Play" }).clicked() {
                if playing {
                    self.sounds.audio.stop();
                } else {
                    self.play_sound(&s);
                }
            }
            if ui.button("Export…").clicked() {
                if let Some(i) = self.sounds.selected {
                    self.export_one_sound(i);
                }
            }
            if ui.button("Copy name").clicked() {
                ui.ctx().copy_text(s.name.clone());
            }
        });
        ui.separator();
        let category = s.name.split(['/', '\\']).next().filter(|c| *c != s.name).unwrap_or("-").to_string();
        let seconds = s.seconds();
        let kbps = seconds.filter(|&l| l > 0.0).map(|l| format!("{:.0} kbps", s.data.len() as f32 * 8.0 / l / 1000.0));
        egui::Grid::new("sound_header").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
            let row = |ui: &mut egui::Ui, k: &str, v: String| {
                ui.weak(k);
                ui.label(v);
                ui.end_row();
            };
            row(ui, "category", category);
            row(ui, "zone", s.zone.clone());
            row(ui, "codec", format!("{} (tag {:#x})", s.format_name(), s.format));
            row(ui, "rate", format!("{} Hz", s.rate));
            row(ui, "channels", s.channels.to_string());
            if s.bits > 0 {
                row(ui, "bits", s.bits.to_string());
            }
            if s.block_align > 0 {
                row(ui, "block", format!("{} bytes", s.block_align));
            }
            row(ui, "length", seconds.map_or("?".into(), clock));
            row(ui, "frames", s.frames().map_or("?".into(), |f| f.to_string()));
            row(ui, "size", format!("{:.1} KiB", s.data.len() as f32 / 1024.0));
            if let Some(k) = kbps {
                row(ui, "bitrate", k);
            }
        });
        let Some((vi, view, _)) = &self.sounds.view else {
            ui.separator();
            ui.weak("Not analysed: this format is not decoded here.");
            return;
        };
        if Some(*vi) != self.sounds.selected {
            return;
        }
        let st = &view.stats;
        ui.separator();
        egui::Grid::new("sound_stats").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
            let row = |ui: &mut egui::Ui, k: &str, v: String| {
                ui.weak(k);
                ui.label(v);
                ui.end_row();
            };
            row(ui, "peak", db_text(st.peak_db));
            row(ui, "rms", db_text(st.rms_db));
            row(ui, "centroid", format!("{:.0} Hz", st.centroid_hz));
            row(ui, "crossings", st.crossings.to_string());
            row(ui, "silent", if st.silent { "yes" } else { "no" }.to_string());
            row(ui, "decoded", format!("{} frames, {}", st.frames, clock(st.seconds)));
            row(ui, "attack", format!("{:.3}s", st.attack_s));
            row(ui, "head / tail", format!("{:.3}s / {:.3}s", st.head_s, st.tail_s));
        });
    }

    /// The strip at the bottom: transport and one of the visuals of the selected sound.
    fn sound_player(&mut self, ui: &mut egui::Ui) {
        let Some(i) = self.sounds.selected else {
            ui.weak("Select a sound to play it: ↑ ↓ to move, Space to play or stop, E to export, Ctrl+C to copy the name.");
            return;
        };
        let Some(s) = self.sounds.sounds.get(i).cloned() else { return };
        let playing = self.sounds.audio.playing();
        let before_fx = self.settings.sound_fx.clone();
        ui.horizontal_wrapped(|ui| {
            let btn_text = if playing { "⏹ Stop" } else { "▶ Play" };
            if ui.button(btn_text).clicked() {
                if playing {
                    self.sounds.audio.stop();
                } else {
                    self.play_sound(&s);
                }
            }
            let pos = self.sounds.audio.position().filter(|_| self.sounds.audio.playing());
            ui.monospace(format!("{} / {}", clock(pos.map_or(0.0, |p| p.as_secs_f32())), s.seconds().map_or("?".into(), clock)));
            ui.separator();
            ui.weak("View");
            let mut active_visual = self.sounds.visual_override.unwrap_or(self.settings.sound_fx.visual);
            for (v, name) in SoundVisual::ALL {
                if ui.selectable_value(&mut active_visual, v, name).clicked() {
                    self.sounds.visual_override = None;
                    self.settings.sound_fx.visual = v;
                }
            }
            ui.separator();
            ui.weak("Color");
            let mut active_mode = self.sounds.mode_override.unwrap_or(self.settings.sound_fx.mode);
            for (m, name) in SoundVisualMode::ALL {
                if ui.selectable_value(&mut active_mode, m, name).clicked() {
                    self.sounds.mode_override = None;
                    self.settings.sound_fx.mode = m;
                }
            }
            if active_mode == SoundVisualMode::Studio {
                ui.checkbox(&mut self.settings.sound_fx.pulse, "Pulse").on_hover_text("pulse the accent with live loudness");
            } else {
                egui::ComboBox::from_id_salt("reactive_palette").width(84.0).selected_text(self.settings.sound_fx.reactive_palette.code()).show_ui(ui, |ui| {
                    for (p, name) in ReactivePalette::ALL {
                        ui.selectable_value(&mut self.settings.sound_fx.reactive_palette, p, name);
                    }
                });
            }
            ui.menu_button("Theme ▾", |ui| {
                ui.set_min_width(250.0);
                let fx = &mut self.settings.sound_fx;
                ui.strong("Scan & pulse");
                ui.checkbox(&mut fx.glow_scan, "Glowing scan");
                ui.add_enabled(fx.glow_scan, egui::Slider::new(&mut fx.scan_fade_s, settings::SCAN_FADE_RANGE.0..=settings::SCAN_FADE_RANGE.1).step_by(0.05).suffix(" s").text("Scan fade"));
                ui.add(egui::Slider::new(&mut fx.pulse_strength, 0.0..=1.0).step_by(0.05).text("Pulse strength"));
                ui.separator();
                ui.strong("Reactive palette");
                ui.horizontal_wrapped(|ui| {
                    for (p, name) in ReactivePalette::ALL {
                        ui.selectable_value(&mut fx.reactive_palette, p, name);
                    }
                });
                ui.separator();
                ui.strong("Pro-Q Analyser");
                ui.checkbox(&mut fx.analyser_trail, "Fading trail");
                ui.checkbox(&mut fx.analyser_peak_hold, "Peak hold");
                ui.add_enabled(fx.analyser_peak_hold, egui::Slider::new(&mut fx.analyser_hold_frames, settings::HOLD_FRAMES_RANGE.0..=settings::HOLD_FRAMES_RANGE.1).text("Hold frames"));
                ui.add(egui::Slider::new(&mut fx.analyser_fill, settings::ANALYSER_FILL_RANGE.0..=settings::ANALYSER_FILL_RANGE.1).step_by(0.02).text("Fill opacity"));
            });
            if self.settings.sound_fx != before_fx {
                self.save_settings();
            }
            if !matches!(active_visual, SoundVisual::Spectrum | SoundVisual::ProQ) {
                ui.weak("click to seek");
            }
        });
        if let Some(e) = &self.sounds.audio.error {
            ui.colored_label(Color32::from_rgb(220, 120, 80), e);
        }
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 150.0), Sense::click());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
        painter.rect_stroke(rect, 4.0, Stroke::new(1.0, Color32::from_white_alpha(18)), StrokeKind::Inside);
        let base = self.settings.accent;
        let t01 = self.sounds.audio.position().filter(|_| self.sounds.audio.playing()).and_then(|pos| s.seconds().filter(|l| *l > 0.0).map(|len| (pos.as_secs_f32() / len).clamp(0.0, 1.0)));
        let Some((vi, view, tex)) = self.sounds.view.clone() else {
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, "not decoded here", egui::FontId::proportional(13.0), Color32::from_gray(120));
            return;
        };
        if vi != i {
            return;
        }
        let now_inst = Instant::now();
        let dt = self.sounds.fx.last_frame.replace(now_inst).map_or(1.0 / 60.0, |p| (now_inst - p).as_secs_f32().clamp(0.001, 0.1));
        let fx_cfg = self.settings.sound_fx.clone();
        let active_mode = self.sounds.mode_override.unwrap_or(fx_cfg.mode);
        let active_visual = self.sounds.visual_override.unwrap_or(fx_cfg.visual);

        // Track playhead across stop/end transitions so the glowing scan fades right where playback stopped.
        if let Some(t) = t01 {
            self.sounds.fx.last_t01 = Some(t);
            self.sounds.fx.stop_at = None;
            self.sounds.fx.was_playing = true;
        } else if self.sounds.fx.was_playing {
            self.sounds.fx.was_playing = false;
            let stop_t = match self.sounds.fx.last_t01 {
                Some(t) if t >= 0.94 => 1.0,
                Some(t) => t,
                None => 0.0,
            };
            self.sounds.fx.stop_at = Some((stop_t, now_inst));
        }
        let stop_fade = self.sounds.fx.stop_at.and_then(|(st, at)| {
            let elapsed = (now_inst - at).as_secs_f32();
            if fx_cfg.glow_scan && elapsed < fx_cfg.scan_fade_s {
                let a = (1.0 - elapsed / fx_cfg.scan_fade_s.max(0.05)).clamp(0.0, 1.0);
                Some((st, a * a))
            } else {
                None
            }
        });
        if stop_fade.is_none() && !playing {
            self.sounds.fx.stop_at = None;
        }

        let loud = t01.map_or(0.0, |t| soundview::pulse_k(&view.peaks, t));
        let k = if active_mode == SoundVisualMode::Studio && fx_cfg.pulse { loud } else { 0.0 };
        let accent = match active_mode {
            SoundVisualMode::Reactive => {
                if let Some(t) = t01 {
                    let live_hz = soundview::live_centroid_hz(&view.spectrogram, view.spec_cols, view.rate, t);
                    let target = soundview::reactive_rgb(fx_cfg.reactive_palette, base, loud, live_hz, view.rate as f32 / 2.0);
                    let alpha = 1.0 - (-dt * 14.0).exp();
                    let cur = self.sounds.fx.reactive_rgb.get_or_insert([base[0] as f32, base[1] as f32, base[2] as f32]);
                    for ch in 0..3 {
                        cur[ch] += (target[ch] as f32 - cur[ch]) * alpha;
                    }
                    Color32::from_rgb(cur[0].round().clamp(0.0, 255.0) as u8, cur[1].round().clamp(0.0, 255.0) as u8, cur[2].round().clamp(0.0, 255.0) as u8)
                } else {
                    self.sounds.fx.reactive_rgb = None;
                    Color32::from_rgb(base[0], base[1], base[2])
                }
            }
            SoundVisualMode::Studio => {
                self.sounds.fx.reactive_rgb = None;
                let hot = soundview::pulse_rgb(base, k, fx_cfg.pulse_strength);
                Color32::from_rgb(hot[0], hot[1], hot[2])
            }
        };

        // Smooth live VU meter state for time-based visualisers.
        let vu_target = if t01.is_some() { loud } else { 0.0 };
        let vu_rate = if vu_target > self.sounds.fx.vu_level { 30.0 } else { 10.0 };
        self.sounds.fx.vu_level += (vu_target - self.sounds.fx.vu_level) * (1.0 - (-dt * vu_rate).exp());
        if self.sounds.fx.vu_level >= self.sounds.fx.vu_peak.0 {
            self.sounds.fx.vu_peak = (self.sounds.fx.vu_level, 0.35);
        } else if self.sounds.fx.vu_peak.1 > 0.0 {
            self.sounds.fx.vu_peak.1 = (self.sounds.fx.vu_peak.1 - dt).max(0.0);
        } else {
            self.sounds.fx.vu_peak.0 = (self.sounds.fx.vu_peak.0 - 0.9 * dt).max(self.sounds.fx.vu_level);
        }
        let vu_active = self.sounds.fx.vu_level > 0.005 || self.sounds.fx.vu_peak.0 > 0.005;

        let grid = Stroke::new(1.0, Color32::from_white_alpha(18));
        let label = |p: egui::Pos2, t: String| {
            painter.text(p, egui::Align2::LEFT_TOP, t, egui::FontId::monospace(10.0), Color32::from_gray(140));
        };
        let mut anim_active = false;
        match active_visual {
            SoundVisual::Waveform => {
                let (mid, half) = (rect.center().y, rect.height() / 2.0 - 6.0);
                painter.line_segment([egui::pos2(rect.left(), mid), egui::pos2(rect.right(), mid)], grid);
                let head_x = t01.map(|t| rect.left() + t * rect.width());
                let reactive_active = active_mode == SoundVisualMode::Reactive && t01.is_some();
                let pulse_on = active_mode == SoundVisualMode::Studio && fx_cfg.pulse && t01.is_some();
                let nyq = view.rate as f32 / 2.0;
                for (pk, v) in view.peaks.iter().enumerate() {
                    let frac = (pk as f32 + 0.5) / view.peaks.len() as f32;
                    let x = rect.left() + frac * rect.width();
                    let played = head_x.map_or(true, |hx| x <= hx);
                    // Travelling energy halo around the playhead so waveforms visibly swell and brighten as the needle passes.
                    let prox = head_x.map_or(0.0, |hx| (1.0 - (x - hx).abs() / 26.0).clamp(0.0, 1.0));
                    let swell = if (pulse_on || reactive_active) && prox > 0.0 { 1.0 + 0.16 * loud * prox } else { 1.0 };
                    let bar_rgb = if reactive_active && played {
                        let hz = soundview::live_centroid_hz(&view.spectrogram, view.spec_cols, view.rate, frac);
                        let c = soundview::reactive_rgb(fx_cfg.reactive_palette, base, (*v * 0.7 + loud * 0.3).clamp(0.0, 1.0), hz, nyq);
                        Color32::from_rgb(c[0], c[1], c[2])
                    } else {
                        accent
                    };
                    let col = if played {
                        if prox > 0.01 && (pulse_on || reactive_active) {
                            let hot = soundview::pulse_rgb([bar_rgb.r(), bar_rgb.g(), bar_rgb.b()], prox * (0.4 + 0.6 * loud), 0.75);
                            Color32::from_rgb(hot[0], hot[1], hot[2])
                        } else {
                            bar_rgb
                        }
                    } else {
                        bar_rgb.gamma_multiply(0.35)
                    };
                    let h = (v * swell).min(1.0) * half;
                    painter.line_segment([egui::pos2(x, mid - h), egui::pos2(x, mid + h)], Stroke::new(1.2, col));
                }
                if vu_active {
                    paint_vu_meter(&painter, &rect, self.sounds.fx.vu_level, self.sounds.fx.vu_peak.0, accent);
                }
            }
            SoundVisual::Spectrogram => {
                if let Some(t) = &tex {
                    painter.image(t.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                }
                let nyq = view.rate as f32 / 2.0;
                for f in [1000.0f32, 5000.0, 10000.0, 15000.0, 20000.0] {
                    if f < nyq {
                        let y = rect.bottom() - f / nyq * rect.height();
                        painter.line_segment([egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)], grid);
                        label(egui::pos2(rect.left() + 3.0, y), format!("{} kHz", f / 1000.0));
                    }
                }
                if t01.is_some() && (active_mode == SoundVisualMode::Reactive || (active_mode == SoundVisualMode::Studio && fx_cfg.pulse)) {
                    let strength = if active_mode == SoundVisualMode::Reactive { 0.45 + 0.55 * loud } else { 0.30 + 0.70 * k };
                    painter.rect_stroke(rect, 4.0, Stroke::new(2.0, accent.gamma_multiply(strength)), StrokeKind::Inside);
                }
                if vu_active {
                    paint_vu_meter(&painter, &rect, self.sounds.fx.vu_level, self.sounds.fx.vu_peak.0, accent);
                }
            }
            SoundVisual::Loudness => {
                let n = view.envelope_db.len().max(2);
                for d in [-20.0f32, -40.0, -60.0, -80.0] {
                    let y = rect.top() + d / soundview::FLOOR_DB * rect.height();
                    painter.line_segment([egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)], grid);
                    label(egui::pos2(rect.left() + 3.0, y), format!("{d} dB"));
                }
                let pts: Vec<egui::Pos2> = view.envelope_db.iter().enumerate().map(|(ek, d)| egui::pos2(rect.left() + ek as f32 / (n - 1) as f32 * rect.width(), rect.top() + d.min(0.0) / soundview::FLOOR_DB * rect.height())).collect();
                paint_analyser_fill(&painter, &rect, &pts, accent, 0.24);
                let head_x = t01.map(|t| rect.left() + t * rect.width());
                if let Some(hx) = head_x {
                    let mut played_pts = Vec::new();
                    let mut unplayed_pts = Vec::new();
                    for &p in &pts {
                        if p.x <= hx {
                            played_pts.push(p);
                        } else {
                            if unplayed_pts.is_empty() && !played_pts.is_empty() {
                                unplayed_pts.push(*played_pts.last().unwrap());
                            }
                            unplayed_pts.push(p);
                        }
                    }
                    if played_pts.len() >= 2 {
                        painter.add(egui::Shape::line(played_pts.clone(), Stroke::new(3.5, accent.gamma_multiply(0.35))));
                        painter.add(egui::Shape::line(played_pts, Stroke::new(1.8, accent)));
                    }
                    if unplayed_pts.len() >= 2 {
                        painter.add(egui::Shape::line(unplayed_pts, Stroke::new(1.3, accent.gamma_multiply(0.38))));
                    }
                    // Live glowing bead riding the envelope curve at the playhead.
                    if let Some(t) = t01 {
                        let pos_f = t * (n - 1) as f32;
                        let a = (pos_f.floor() as usize).min(n - 1);
                        let b = (a + 1).min(n - 1);
                        let d_at = view.envelope_db[a] * (1.0 - pos_f.fract()) + view.envelope_db[b] * pos_f.fract();
                        let hy = rect.top() + d_at.min(0.0) / soundview::FLOOR_DB * rect.height();
                        painter.circle_filled(egui::pos2(hx, hy), 6.5 + 4.0 * loud, accent.gamma_multiply(0.24));
                        painter.circle_filled(egui::pos2(hx, hy), 3.0, Color32::WHITE);
                        painter.circle_stroke(egui::pos2(hx, hy), 4.0, Stroke::new(1.5, accent));
                    }
                } else {
                    painter.add(egui::Shape::line(pts.clone(), Stroke::new(3.0, accent.gamma_multiply(0.25))));
                    painter.add(egui::Shape::line(pts, Stroke::new(1.5, accent)));
                }
                if vu_active {
                    paint_vu_meter(&painter, &rect, self.sounds.fx.vu_level, self.sounds.fx.vu_peak.0, accent);
                }
            }
            SoundVisual::Spectrum | SoundVisual::ProQ => {
                let nyq = view.rate as f32 / 2.0;
                for d in [-20.0f32, -40.0, -60.0, -80.0] {
                    let y = rect.top() + d / soundview::FLOOR_DB * rect.height();
                    painter.line_segment([egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)], grid);
                    label(egui::pos2(rect.left() + 3.0, y), format!("{d} dB"));
                }
                // Frequency grid on the log axis, 20 Hz to Nyquist.
                let (lo, hi) = (20f32.ln(), nyq.max(40.0).ln());
                for (f, show_label) in [(50.0f32, false), (100.0, true), (200.0, false), (500.0, true), (1000.0, true), (2000.0, false), (5000.0, true), (10000.0, true), (20000.0, false)] {
                    if f < nyq {
                        let x = rect.left() + (f.ln() - lo) / (hi - lo) * rect.width();
                        painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], grid);
                        if show_label {
                            label(egui::pos2(x + 3.0, rect.bottom() - 13.0), if f >= 1000.0 { format!("{} kHz", f / 1000.0) } else { format!("{f} Hz") });
                        }
                    }
                }
                if active_visual == SoundVisual::ProQ {
                    anim_active = self.paint_analyser(&rect, &painter, &view, &accent, t01, playing, dt, &fx_cfg, resp.hover_pos());
                } else {
                    // Live 64-band EQ bars with smooth attack/release & falling white peak caps (animates in both Studio & Reactive!).
                    let raw = live_curve_eq(&view, t01, LIVE_EQ_BARS);
                    if self.sounds.fx.eq_bars.len() != raw.len() {
                        self.sounds.fx.eq_bars = raw.clone();
                        self.sounds.fx.eq_peaks = raw.iter().map(|&d| (d, 0.0)).collect();
                    }
                    for (idx, &target) in raw.iter().enumerate() {
                        let cur = &mut self.sounds.fx.eq_bars[idx];
                        let rate = if target > *cur { 32.0 } else { 11.0 };
                        *cur += (target - *cur) * (1.0 - (-dt * rate).exp());
                        if (*cur - target).abs() > 0.15 {
                            anim_active = true;
                        } else {
                            *cur = target;
                        }
                        let (pk, hold) = &mut self.sounds.fx.eq_peaks[idx];
                        if *cur >= *pk {
                            *pk = *cur;
                            *hold = 0.30;
                        } else if *hold > 0.0 {
                            *hold = (*hold - dt).max(0.0);
                            anim_active = true;
                        } else {
                            *pk = (*pk - 22.0 * dt).max(*cur);
                            if *pk > *cur + 0.15 {
                                anim_active = true;
                            }
                        }
                    }
                    let nb = self.sounds.fx.eq_bars.len().max(1);
                    let bw = rect.width() / nb as f32;
                    let reactive_bars = active_mode == SoundVisualMode::Reactive && t01.is_some();
                    for (bk, &d) in self.sounds.fx.eq_bars.iter().enumerate() {
                        let top = rect.top() + d.min(0.0) / soundview::FLOOR_DB * rect.height();
                        let x = rect.left() + bk as f32 * bw;
                        let bar_rect = egui::Rect::from_min_max(egui::pos2(x + 0.75, top), egui::pos2(x + bw - 0.75, rect.bottom()));
                        let bar_col = if reactive_bars {
                            let f_band = (lo + (hi - lo) * (bk as f32 + 0.5) / nb as f32).exp();
                            let level01 = ((d - soundview::FLOOR_DB) / -soundview::FLOOR_DB).clamp(0.0, 1.0);
                            let c = soundview::reactive_rgb(fx_cfg.reactive_palette, base, (level01 * 0.75 + loud * 0.25).clamp(0.0, 1.0), f_band, nyq);
                            Color32::from_rgb(c[0], c[1], c[2])
                        } else {
                            accent
                        };
                        painter.rect_filled(bar_rect, 1.0, bar_col.gamma_multiply(0.78));
                        if bar_rect.height() > 2.0 {
                            painter.line_segment([egui::pos2(x + 0.75, top), egui::pos2(x + bw - 0.75, top)], Stroke::new(1.2, Color32::from_white_alpha(190)));
                        }
                        let pk_top = rect.top() + self.sounds.fx.eq_peaks[bk].0.min(0.0) / soundview::FLOOR_DB * rect.height();
                        if pk_top < top - 1.5 {
                            painter.line_segment([egui::pos2(x + 1.0, pk_top), egui::pos2(x + bw - 1.0, pk_top)], Stroke::new(1.2, Color32::from_white_alpha(165)));
                        }
                    }
                }
            }
        }
        // Glowing scan & playhead across the track bar (on Spectrum/Pro-Q, only the bottom progress scan runs so it doesn't cross the Hz axis).
        let is_time_plot = !matches!(active_visual, SoundVisual::Spectrum | SoundVisual::ProQ);
        if is_time_plot && resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if let Some(len) = s.seconds().filter(|l| *l > 0.0) {
            if let Some(t) = t01 {
                let x = rect.left() + t * rect.width();
                let tail_w = ((fx_cfg.scan_fade_s / len.max(0.1)).clamp(0.04, 0.35) * rect.width() * (0.65 + 0.55 * loud)).clamp(18.0, rect.width() * 0.4);
                let visible = active_mode != SoundVisualMode::Reactive || loud > 0.01;
                if fx_cfg.glow_scan && visible {
                    paint_glow_scan(&painter, &rect, x, tail_w, accent, 0.75 + 0.25 * loud, is_time_plot);
                }
                if is_time_plot {
                    if visible {
                        painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], Stroke::new(5.0, accent.gamma_multiply(0.25)));
                        painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], Stroke::new(2.8, accent.gamma_multiply(0.70)));
                    }
                    painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], Stroke::new(1.5, Color32::WHITE));
                    painter.add(egui::Shape::convex_polygon(
                        vec![egui::pos2(x - 3.5, rect.top()), egui::pos2(x + 3.5, rect.top()), egui::pos2(x, rect.top() + 5.0)],
                        Color32::WHITE,
                        Stroke::NONE,
                    ));
                    painter.add(egui::Shape::convex_polygon(
                        vec![egui::pos2(x - 3.5, rect.bottom()), egui::pos2(x + 3.5, rect.bottom()), egui::pos2(x, rect.bottom() - 5.0)],
                        Color32::WHITE,
                        Stroke::NONE,
                    ));
                }
            } else if let Some((stop_t, fade)) = stop_fade {
                let x = rect.left() + stop_t * rect.width();
                let tail_w = ((fx_cfg.scan_fade_s / len.max(0.1)).clamp(0.04, 0.35) * rect.width()).clamp(18.0, rect.width() * 0.4);
                paint_glow_scan(&painter, &rect, x, tail_w, accent, fade, is_time_plot);
                if is_time_plot {
                    for (gw, m) in [(22.0, 0.10), (10.0, 0.22), (3.0, 0.55)] {
                        painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], Stroke::new(gw, accent.gamma_multiply(m * fade)));
                    }
                }
            }
            if is_time_plot && resp.clicked() && playing {
                if let Some(p) = resp.interact_pointer_pos() {
                    let seek_s = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0) * len;
                    self.sounds.audio.seek(Duration::from_secs_f32(seek_s));
                }
            }
        }
        if playing || self.sounds.fx.stop_at.is_some() || !self.sounds.trail.is_empty() || anim_active || vu_active {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        }
    }
}

impl App {
    /// Pro-Q style analyser: log axis, gradient-filled curve, multi-pass glow, peak hold + frequency readout, and fading curve trail.
    /// Returns `true` while peak holds are still settling back to the curve.
    fn paint_analyser(&mut self, rect: &egui::Rect, painter: &egui::Painter, view: &View, accent: &Color32, t01: Option<f32>, playing: bool, dt: f32, fx_cfg: &settings::SoundFx, hover: Option<egui::Pos2>) -> bool {
        let bands = live_curve_opt(view, t01);
        if bands.is_empty() {
            return false;
        }
        let (n, nyq) = (bands.len().max(1), view.rate as f32 / 2.0);
        let y_of = |d: f32| rect.top() + d.min(0.0) / soundview::FLOOR_DB * rect.height();
        let x_of = |b: usize, len: usize| {
            let len = len.max(1);
            rect.left() + (b as f32 + 0.5) / len as f32 * rect.width()
        };
        let pts: Vec<egui::Pos2> = bands.iter().enumerate().map(|(b, &d)| egui::pos2(x_of(b, n), y_of(d))).collect();

        // Fading history curves under the live curve.
        if fx_cfg.analyser_trail {
            if playing && t01.is_some() {
                self.sounds.trail.push((bands.clone(), 0));
                if self.sounds.trail.len() > LIVE_TRAIL {
                    self.sounds.trail.remove(0);
                }
            }
            for (old, age) in &self.sounds.trail {
                let a = (1.0 - *age as f32 / (LIVE_TRAIL as f32 * 2.0)).clamp(0.0, 1.0) * 0.25;
                if a <= 0.01 {
                    continue;
                }
                let op: Vec<egui::Pos2> = old.iter().enumerate().map(|(b, &d)| egui::pos2(x_of(b, old.len()), y_of(d))).collect();
                painter.add(egui::Shape::line(op, Stroke::new(1.0, accent.gamma_multiply(a))));
            }
            for (_, age) in self.sounds.trail.iter_mut() {
                *age = age.saturating_add(1);
            }
            self.sounds.trail.retain(|(_, age)| (*age as usize) < LIVE_TRAIL * 2);
        } else {
            self.sounds.trail.clear();
        }

        // Gradient fill down to the floor (vertical strips avoid concave polygon artifacts).
        if fx_cfg.analyser_fill > 0.005 {
            paint_analyser_fill(painter, rect, &pts, *accent, fx_cfg.analyser_fill);
        }
        // Multi-pass Pro-Q glow and crisp bright core line.
        painter.add(egui::Shape::line(pts.clone(), Stroke::new(6.0, accent.gamma_multiply(0.18))));
        painter.add(egui::Shape::line(pts.clone(), Stroke::new(2.2, *accent)));
        painter.add(egui::Shape::line(pts, Stroke::new(1.0, Color32::from_white_alpha(150))));

        // Latched peak-hold line + peak frequency badge.
        let mut held_settling = false;
        if fx_cfg.analyser_peak_hold {
            let held = self.sounds.held.get_or_insert_with(|| vec![(soundview::FLOOR_DB, 0u32); n]);
            if held.len() != n {
                held.resize(n, (soundview::FLOOR_DB, 0));
            }
            for ((h, age), &d) in held.iter_mut().zip(bands.iter()) {
                if d >= *h {
                    *h = d;
                    *age = 0;
                } else {
                    if *age < fx_cfg.analyser_hold_frames {
                        *age = age.saturating_add(1);
                    } else {
                        *h = (*h - HOLD_FALL_DB_PER_S * dt).max(d);
                    }
                    if *h > d + 0.05 {
                        held_settling = true;
                    } else {
                        *h = d;
                        *age = 0;
                    }
                }
            }
            let hpts: Vec<egui::Pos2> = held.iter().enumerate().map(|(b, &(d, _))| egui::pos2(x_of(b, n), y_of(d))).collect();
            painter.add(egui::Shape::line(hpts.clone(), Stroke::new(2.0, accent.gamma_multiply(0.20))));
            painter.add(egui::Shape::line(hpts, Stroke::new(1.0, Color32::from_white_alpha(110))));

            if let Some((bi, _)) = held.iter().enumerate().max_by(|a, b| a.1.0.partial_cmp(&b.1.0).unwrap()) {
                let peak_db = held[bi].0;
                if peak_db > soundview::FLOOR_DB + 6.0 {
                    let (hx, hy) = (x_of(bi, n), y_of(peak_db));
                    painter.circle_filled(egui::pos2(hx, hy), 2.5, Color32::WHITE);
                    painter.circle_stroke(egui::pos2(hx, hy), 4.5, Stroke::new(1.0, *accent));

                    let (lo, hi) = (20f32.ln(), nyq.max(40.0).ln());
                    let f = (lo + (hi - lo) * (bi as f32 + 0.5) / n as f32).exp();
                    let hz_txt = if f >= 1000.0 { format!("{:.2} kHz", f / 1000.0) } else { format!("{:.0} Hz", f) };
                    let tag_txt = format!("{hz_txt}  {peak_db:.1} dB");

                    let font_id = egui::FontId::monospace(9.5);
                    let gal = painter.layout_no_wrap(tag_txt, font_id, Color32::from_white_alpha(230));
                    let pill_w = gal.size().x + 10.0;
                    let pill_h = gal.size().y + 4.0;
                    let pill_x = (hx - pill_w / 2.0).clamp(rect.left() + 4.0, rect.right() - pill_w - 4.0);
                    let pill_y = (hy - pill_h - 7.0).max(rect.top() + 3.0);
                    let pill_rect = egui::Rect::from_min_size(egui::pos2(pill_x, pill_y), egui::vec2(pill_w, pill_h));

                    painter.rect_filled(pill_rect, 3.0, Color32::from_black_alpha(215));
                    painter.rect_stroke(pill_rect, 3.0, Stroke::new(1.0, accent.gamma_multiply(0.65)), StrokeKind::Inside);
                    painter.galley(pill_rect.min + egui::vec2(5.0, 2.0), gal, Color32::from_white_alpha(230));
                }
            }
        } else {
            self.sounds.held = None;
        }

        // Pro-Q style hover crosshair + frequency/dB readout.
        if let Some(p) = hover.filter(|p| rect.contains(*p)) {
            let cross = Stroke::new(1.0, Color32::from_white_alpha(26));
            painter.line_segment([egui::pos2(p.x, rect.top()), egui::pos2(p.x, rect.bottom())], cross);
            painter.line_segment([egui::pos2(rect.left(), p.y), egui::pos2(rect.right(), p.y)], cross);

            let u = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            let bi = ((u * n as f32) as usize).min(n - 1);
            let curve_y = y_of(bands[bi]);
            painter.circle_stroke(egui::pos2(p.x, curve_y), 4.0, Stroke::new(1.5, *accent));
            painter.circle_filled(egui::pos2(p.x, curve_y), 2.0, Color32::WHITE);

            let (lo, hi) = (20f32.ln(), nyq.max(40.0).ln());
            let f = (lo + (hi - lo) * u).exp();
            let d = ((p.y - rect.top()) / rect.height()).clamp(0.0, 1.0) * soundview::FLOOR_DB;
            let hz_txt = if f >= 1000.0 { format!("{:.2} kHz", f / 1000.0) } else { format!("{:.0} Hz", f) };
            let readout = format!("{hz_txt}  {d:.1} dB  (curve: {:.1} dB)", bands[bi]);

            let font_id = egui::FontId::monospace(10.0);
            let gal = painter.layout_no_wrap(readout, font_id, Color32::from_white_alpha(220));
            let badge_w = gal.size().x + 12.0;
            let badge_h = gal.size().y + 6.0;
            let badge_rect = egui::Rect::from_min_size(egui::pos2(rect.right() - badge_w - 6.0, rect.top() + 6.0), egui::vec2(badge_w, badge_h));
            painter.rect_filled(badge_rect, 4.0, Color32::from_black_alpha(210));
            painter.rect_stroke(badge_rect, 4.0, Stroke::new(1.0, Color32::from_white_alpha(35)), StrokeKind::Inside);
            painter.galley(badge_rect.min + egui::vec2(6.0, 3.0), gal, Color32::from_white_alpha(220));
        }
        held_settling
    }
}

/// The curve at the playhead, or the time-averaged spectrum resampled to `LIVE_BANDS` when stopped.
fn live_curve_opt(view: &View, t01: Option<f32>) -> Vec<f32> {
    t01.map_or_else(|| soundview::resample_db(&view.spectrum_db, soundview::LIVE_BANDS), |t| soundview::live_curve(&view.spectrogram, view.spec_cols, view.rate, t))
}

/// Live EQ curve resampled to `bars` for the `Spectrum` bar visualiser.
fn live_curve_eq(view: &View, t01: Option<f32>, bars: usize) -> Vec<f32> {
    soundview::resample_db(&live_curve_opt(view, t01), bars)
}

/// Crisp live VU strip on the right edge of time-based plots.
fn paint_vu_meter(painter: &egui::Painter, rect: &egui::Rect, level: f32, peak: f32, accent: Color32) {
    let w = 4.5;
    let track = egui::Rect::from_min_max(
        egui::pos2(rect.right() - w - 3.0, rect.top() + 5.0),
        egui::pos2(rect.right() - 3.0, rect.bottom() - 5.0),
    );
    painter.rect_filled(track, 2.0, Color32::from_black_alpha(150));
    let lv = level.clamp(0.0, 1.0);
    if lv > 0.01 {
        let fill_top = track.bottom() - track.height() * lv;
        let fill = egui::Rect::from_min_max(egui::pos2(track.left(), fill_top), track.max);
        painter.rect_filled(fill, 2.0, accent);
    }
    let pk = peak.clamp(0.0, 1.0);
    if pk > 0.01 {
        let py = track.bottom() - track.height() * pk;
        painter.line_segment([egui::pos2(track.left(), py), egui::pos2(track.right(), py)], Stroke::new(1.5, Color32::WHITE));
    }
}

/// Vertical-gradient triangle strip fill under a non-convex analyser curve.
fn paint_analyser_fill(painter: &egui::Painter, rect: &egui::Rect, pts: &[egui::Pos2], accent: Color32, opacity: f32) {
    if pts.len() < 2 {
        return;
    }
    let top_col = accent.gamma_multiply(opacity.clamp(0.0, 0.8));
    let bot_col = accent.gamma_multiply((opacity * 0.08).clamp(0.0, 0.2));
    let mut mesh = egui::epaint::Mesh::default();
    for &p in pts {
        mesh.colored_vertex(p, top_col);
        mesh.colored_vertex(egui::pos2(p.x, rect.bottom()), bot_col);
    }
    for k in 0..pts.len() - 1 {
        let i = (k * 2) as u32;
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i + 1, i + 3, i + 2);
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// Horizontal fading glow scan behind `x_head` + bottom track progress bar.
fn paint_glow_scan(painter: &egui::Painter, rect: &egui::Rect, x_head: f32, width_px: f32, accent: Color32, alpha: f32, full_height: bool) {
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha <= 0.01 {
        return;
    }
    let x_right = x_head.clamp(rect.left(), rect.right());
    if full_height && x_right > rect.left() {
        let x_left = (x_right - width_px.max(4.0)).max(rect.left());
        let stops: [(f32, f32); 5] = [
            (0.0, 0.0),
            (0.25, 0.04),
            (0.55, 0.12),
            (0.82, 0.26),
            (1.0, 0.45),
        ];
        let mut mesh = egui::epaint::Mesh::default();
        for (u, m) in stops {
            let x = x_left + (x_right - x_left) * u;
            let col = accent.gamma_multiply(m * alpha);
            mesh.colored_vertex(egui::pos2(x, rect.top()), col);
            mesh.colored_vertex(egui::pos2(x, rect.bottom()), col);
        }
        for k in 0..stops.len() as u32 - 1 {
            let i = k * 2;
            mesh.add_triangle(i, i + 1, i + 2);
            mesh.add_triangle(i + 1, i + 3, i + 2);
        }
        painter.add(egui::Shape::mesh(mesh));
    }
    // Glowing progress strip along the bottom edge of the track bar.
    if x_right > rect.left() {
        let y = rect.bottom() - 1.5;
        painter.line_segment([egui::pos2(rect.left(), y), egui::pos2(x_right, y)], Stroke::new(4.0, accent.gamma_multiply(0.28 * alpha)));
        painter.line_segment([egui::pos2(rect.left(), y), egui::pos2(x_right, y)], Stroke::new(2.0, accent.gamma_multiply(0.85 * alpha)));
    }
}
