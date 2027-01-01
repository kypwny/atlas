//! The Sounds tab: the loaded sounds of one zone (Call of Duty 4, Modern Warfare 2, Modern Warfare 3), listed, played and
//! exported as WAV. They are read from the zone file, so no game has to be running.

use super::App;
use crate::log;
use crate::query::Query;
use crate::settings::{self, ReactivePalette, SoundVisual, SoundVisualMode};
use crate::sound::{self, Sound};
use crate::soundview::{self, View};
use crate::zone::export as zexport;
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
    /// Smoothed stereo L/R live VU levels (0..1) and falling peak caps `(level, hold_timer_s)`.
    vu_l: f32,
    vu_r: f32,
    vu_peak_l: (f32, f32),
    vu_peak_r: (f32, f32),
    /// Smoothed 64-band live EQ bars (dB) and falling peak caps `(dB, hold_timer_s)` for `Spectrum`.
    eq_bars: Vec<f32>,
    eq_peaks: Vec<(f32, f32)>,
    /// Smoothed live curve (dB) for `Pro` analyser attack/release ballistics.
    pro_curve: Vec<f32>,
}

impl Audio {
    fn play(&mut self, s: &Sound, volume: f32) -> Result<(), String> {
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
        player.set_volume(volume.clamp(0.0, 2.0));
        player.append(rodio::buffer::SamplesBuffer::new(ch, rate, samples));
        self.player = Some(player);
        self.started = Some(Instant::now());
        Ok(())
    }

    fn set_volume(&self, volume: f32) {
        if let Some(p) = &self.player {
            p.set_volume(volume.clamp(0.0, 2.0));
        }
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

#[derive(Clone)]
enum SoundSource {
    Zone(PathBuf),
    Iwd(PathBuf),
    Sab(PathBuf),
    Ifs(PathBuf),
}

#[derive(Default)]
pub(super) struct SoundState {
    zones: Vec<(String, SoundSource)>,
    for_root: Option<PathBuf>,
    zone: Option<usize>,
    sounds: Vec<Arc<Sound>>,
    filter: String,
    applied: Option<(String, crate::settings::SortKey, crate::settings::SortDir, usize)>,
    visible: Vec<usize>,
    selected: Option<usize>,
    pub(super) message: Option<String>,
    rx: Option<Receiver<Result<Vec<Sound>, String>>>,
    export_rx: Option<Receiver<(Vec<(String, Done)>, String)>>,
    audio: Audio,
    volume: f32,
    muted: bool,
    looping: bool,
    /// What was worked out about the selected sound: (sound index, figures and curves, the spectrogram as a texture).
    view: Option<(usize, Arc<View>, Option<TextureHandle>)>,
    /// Optional `ATLAS_SOUND_VISUAL` / `ATLAS_SOUND_MODE` overrides for screenshots without mutating saved settings.
    visual_override: Option<SoundVisual>,
    mode_override: Option<SoundVisualMode>,
    export_format: sound::AudioFormat,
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
    /// `analyser_hold_frames`, then falls toward the curve. `None` until the first Pro paint sizes it.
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
        let rel_of = |p: &PathBuf| p.strip_prefix(&root).unwrap_or(p).to_string_lossy().replace('\\', "/");
        let mut zones: Vec<(String, SoundSource)> = zexport::survey_files(&root)
            .into_iter()
            .filter(|p| sound::can_read_zone_path(p))
            .map(|p| (rel_of(&p), SoundSource::Zone(p)))
            .collect();
        for p in sound::discover_iwds(&root) {
            if sound::iwd_has_audio(&p) {
                zones.push((rel_of(&p), SoundSource::Iwd(p)));
            }
        }
        for p in crate::sab::discover(&root) {
            zones.push((rel_of(&p), SoundSource::Sab(p)));
        }
        if root.join("IIPS").join("IIPSDownload").is_dir() && root.join("IIPS").join("IFS2.dll").is_file() {
            zones.push(("IFS loose sounds".to_string(), SoundSource::Ifs(root.clone())));
        }
        zones.sort_by(|a, b| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()));
        let mode_override = crate::config::env_var("SOUND_MODE").ok().and_then(|s| SoundVisualMode::from_code(&s));
        let visual_override = crate::config::env_var("SOUND_VISUAL").ok().and_then(|s| SoundVisual::from_code(&s));
        self.sounds = SoundState {
            zones,
            for_root: Some(root),
            pending: crate::config::env_var("SOUND_ZONE").ok(),
            visual_override,
            mode_override,
            volume: 1.0,
            ..Default::default()
        };
    }

    fn start_sound_load(&mut self, zone: usize) {
        let Some((name, src)) = self.sounds.zones.get(zone).cloned() else { return };
        let root = self.root.clone();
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
        let job = self.jobs.start(format!("Loading sounds: {name}"));
        std::thread::spawn(move || {
            let _job = job;
            let r = match src {
                SoundSource::Zone(path) => sound::read_zone_with_root(&path, root.as_deref()),
                SoundSource::Iwd(path) => sound::read_iwd(&path),
                SoundSource::Sab(path) => sound::read_sab(&path, root.as_deref()),
                SoundSource::Ifs(root) => sound::read_ifs(&root),
            }
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.sounds.rx = Some(rx);
    }

    pub(super) fn poll_sounds(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.sounds.rx {
            ctx.request_repaint_after(Duration::from_millis(200));
            match rx.try_recv() {
                Ok(r) => {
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
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.sounds.rx = None;
                    self.sounds.message = Some("Sound loader worker ended unexpectedly.".into());
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.sounds.export_rx {
            match rx.try_recv() {
                Ok((marks, msg)) => {
                    self.sounds.export_rx = None;
                    for (n, d) in marks {
                        self.sounds.done.insert(n, d);
                    }
                    log::log(format!("sounds: {msg}"));
                    self.sounds.message = Some(msg);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.sounds.export_rx = None;
                    self.sounds.message = Some("Sound export worker ended unexpectedly.".into());
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
    }

    fn refilter_sounds(&mut self) {
        let prefs_now = self.settings.list_prefs(crate::settings::TabId::Sounds).clone();
        let key = (self.sounds.filter.clone(), prefs_now.sort, prefs_now.dir, self.sounds.generation);
        if self.sounds.applied.as_ref() == Some(&key) {
            return;
        }
        let q = Query::parse(&self.sounds.filter, sound::PROPERTIES);
        let mut visible: Vec<usize> = (0..self.sounds.sounds.len())
            .filter(|&i| {
                let s = &self.sounds.sounds[i];
                q.matches(&s.name.to_lowercase(), |p| sound::property(s, p))
            })
            .collect();
        let prefs = self.settings.list_prefs(crate::settings::TabId::Sounds).clone();
        let sort = prefs.sort;
        crate::app::assetlist::sort_indices(
            &mut visible,
            |i| match sort {
                crate::settings::SortKey::Size => crate::app::assetlist::SortVal::Bytes(self.sounds.sounds[i].data.len() as u64),
                _ => crate::app::assetlist::SortVal::Name(self.sounds.sounds[i].name.to_lowercase()),
            },
            &prefs,
        );
        self.sounds.visible = visible;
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
        let vol = if self.sounds.muted { 0.0 } else { self.sounds.volume };
        if let Err(e) = self.sounds.audio.play(s, vol) {
            self.sounds.audio.error = Some(e);
        } else {
            self.sounds.audio.error = None;
        }
    }

    fn export_sounds(&mut self, which: Vec<usize>) {
        let Some(base) = rfd::FileDialog::new().set_title("Folder for the sounds (a named folder is created inside)").pick_folder() else { return };
        let list: Vec<Arc<Sound>> = which.iter().filter_map(|&i| self.sounds.sounds.get(i).cloned()).collect();
        let dir = crate::export::named_dir(&base, &if list.len() == 1 { list[0].name.clone() } else { "sounds".to_string() });
        let fmt = self.sounds.export_format;
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        let export_total = list.len();
        self.sounds.message = Some(format!("Writing {export_total} sounds …"));
        let job = self.jobs.start(format!("Exporting sounds ({export_total})"));
        job.set_progress(0, export_total);
        std::thread::spawn(move || {
            let _job = job;
            let mut marks = Vec::new();
            for (idx, s) in list.iter().enumerate() {
                let r = sound::write_all_as(&[s.as_ref()], &dir, fmt);
                marks.push((s.name.clone(), if r.is_ok() { Done::Exported } else { Done::Failed }));
                _job.set_progress(idx + 1, export_total);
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
        let (ext, bytes) = s.export_as(self.sounds.export_format);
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
            crate::app::assetlist::empty_folder_state(ui, "Sounds");
            return;
        }
        let busy = self.sounds.rx.is_some();
        {
            let mut prefs = self.settings.list_prefs(crate::settings::TabId::Sounds).clone();
            prefs.query = std::mem::take(&mut self.sounds.filter);
            crate::app::assetlist::controls(
                ui,
                crate::settings::TabId::Sounds,
                &mut prefs,
                &[crate::settings::SortKey::Name, crate::settings::SortKey::Size],
                &mut self.focus_search,
                &self.theme.icons,
            );
            self.sounds.filter = prefs.query.clone();
            if prefs != *self.settings.list_prefs(crate::settings::TabId::Sounds) {
                self.settings.lists.insert(crate::settings::TabId::Sounds, prefs);
                self.save_settings();
            }
        }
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
            ui.weak(format!("{} sound sources", self.sounds.zones.len()));
            ui.separator();
            egui::ComboBox::from_id_salt("sound_export_fmt").width(68.0).selected_text(self.sounds.export_format.ext().to_uppercase()).show_ui(ui, |ui| {
                for (fmt, label) in sound::AudioFormat::ALL {
                    ui.selectable_value(&mut self.sounds.export_format, fmt, label);
                }
            });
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

        egui::Panel::right("sound_meta").resizable(true).default_size(330.0).show(ui, |ui| super::fixed_panel_ui(ui, |ui| self.sound_details(ui)));
        egui::Panel::bottom("sound_player")
            .resizable(true)
            .default_size(226.0)
            .min_size(170.0)
            .max_size(460.0)
            .show(ui, |ui| super::fixed_panel_ui(ui, |ui| self.sound_player(ui)));
        let row_h = crate::app::assetlist::row_height(ui);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, row_h, self.sounds.visible.len(), |ui, range| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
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
            ui.weak("Select a sound to play it: Up/Down to move, Space to play or stop, E to export, Ctrl+C to copy the name.");
            return;
        };
        let Some(s) = self.sounds.sounds.get(i).cloned() else { return };
        let mut playing = self.sounds.audio.playing();
        if self.sounds.looping && self.sounds.fx.was_playing && !playing && self.sounds.audio.started.is_some() {
            self.play_sound(&s);
            playing = self.sounds.audio.playing();
        }
        if !ui.ctx().egui_wants_keyboard_input() && ui.input(|i| i.key_pressed(egui::Key::L)) {
            self.sounds.looping = !self.sounds.looping;
        }
        let before_fx = self.settings.sound_fx.clone();
        ui.horizontal_wrapped(|ui| {
            let btn_text = if playing { "Stop" } else { "Play" };
            if ui.button(btn_text).on_hover_text("Space").clicked() {
                if playing {
                    self.sounds.audio.stop();
                } else {
                    self.play_sound(&s);
                }
            }
            let pos = self.sounds.audio.position().filter(|_| self.sounds.audio.playing());
            ui.monospace(format!("{} / {}", clock(pos.map_or(0.0, |p| p.as_secs_f32())), s.seconds().map_or("?".into(), clock)));
            ui.selectable_label(self.sounds.looping, "Loop")
                .on_hover_text("Repeat playback automatically (L)")
                .clicked()
                .then(|| self.sounds.looping = !self.sounds.looping);
            if ui
                .selectable_label(self.sounds.muted, if self.sounds.muted { "Muted" } else { "Mute" })
                .clicked()
            {
                self.sounds.muted = !self.sounds.muted;
                self.sounds.audio.set_volume(if self.sounds.muted { 0.0 } else { self.sounds.volume });
            }
            let mut vol_pct = (self.sounds.volume * 100.0).round();
            if ui
                .add(egui::Slider::new(&mut vol_pct, 0.0..=150.0).suffix("%").show_value(true))
                .changed()
            {
                self.sounds.volume = (vol_pct / 100.0).clamp(0.0, 1.5);
                if self.sounds.muted && self.sounds.volume > 0.0 {
                    self.sounds.muted = false;
                }
                self.sounds.audio.set_volume(if self.sounds.muted { 0.0 } else { self.sounds.volume });
            }
            ui.separator();
            let mut active_visual = self.sounds.visual_override.unwrap_or(self.settings.sound_fx.visual);
            for (v, name) in SoundVisual::ALL {
                if ui.selectable_value(&mut active_visual, v, name).clicked() {
                    self.sounds.visual_override = None;
                    self.settings.sound_fx.visual = v;
                }
            }
            ui.separator();
            let mut active_mode = self.sounds.mode_override.unwrap_or(self.settings.sound_fx.mode);
            ui.menu_button("Options", |ui| {
                ui.set_min_width(260.0);
                ui.strong("Color mode");
                ui.horizontal(|ui| {
                    for (m, name) in SoundVisualMode::ALL {
                        if ui.selectable_value(&mut active_mode, m, name).clicked() {
                            self.sounds.mode_override = None;
                            self.settings.sound_fx.mode = m;
                        }
                    }
                });
                let fx = &mut self.settings.sound_fx;
                if active_mode == SoundVisualMode::Studio {
                    ui.checkbox(&mut fx.pulse, "Pulse with live loudness");
                }
                ui.separator();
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
                ui.strong("Pro Analyser");
                ui.checkbox(&mut fx.analyser_trail, "Fading trail");
                ui.checkbox(&mut fx.analyser_peak_hold, "Peak hold");
                ui.add_enabled(fx.analyser_peak_hold, egui::Slider::new(&mut fx.analyser_hold_frames, settings::HOLD_FRAMES_RANGE.0..=settings::HOLD_FRAMES_RANGE.1).text("Hold frames"));
                ui.add(egui::Slider::new(&mut fx.analyser_fill, settings::ANALYSER_FILL_RANGE.0..=settings::ANALYSER_FILL_RANGE.1).step_by(0.02).text("Fill opacity"));
                ui.add(egui::Slider::new(&mut fx.analyser_tilt, settings::ANALYSER_TILT_RANGE.0..=settings::ANALYSER_TILT_RANGE.1).step_by(0.5).suffix(" dB/oct").text("Tilt"));
            });
            if self.settings.sound_fx != before_fx {
                self.save_settings();
            }
            if !matches!(active_visual, SoundVisual::Spectrum | SoundVisual::Pro) {
                ui.weak("click to seek");
            }
        });
        if let Some(e) = &self.sounds.audio.error {
            ui.colored_label(crate::app::extras::col(self.theme.colors.error), e);
        }
        let canvas_h = (ui.available_height() - 2.0).max(40.0);
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), canvas_h), Sense::click());
        let painter = ui.painter_at(rect);

        const METER_W: f32 = 26.0;
        const AXIS_H: f32 = 17.0;
        let plot_rect = egui::Rect::from_min_max(rect.min, egui::pos2((rect.right() - METER_W).max(rect.left() + 40.0), (rect.bottom() - AXIS_H).max(rect.top() + 40.0)));
        let axis_rect = egui::Rect::from_min_max(egui::pos2(rect.left(), plot_rect.bottom()), egui::pos2(plot_rect.right(), rect.bottom()));
        let meter_rect = egui::Rect::from_min_max(egui::pos2(plot_rect.right(), rect.top()), rect.max);

        let base = if self.settings.accent_override { self.settings.accent } else { let a = self.theme.colors.accent; [a[0], a[1], a[2]] };
        let t01 = self.sounds.audio.position().filter(|_| self.sounds.audio.playing()).and_then(|pos| s.seconds().filter(|l| *l > 0.0).map(|len| (pos.as_secs_f32() / len).clamp(0.0, 1.0)));
        let Some((vi, view, tex)) = self.sounds.view.clone() else {
            paint_studio_backdrop(&painter, &rect, &plot_rect, &axis_rect, &meter_rect, Color32::from_rgb(base[0], base[1], base[2]), 0.0);
            painter.text(plot_rect.center(), egui::Align2::CENTER_CENTER, "not decoded here", egui::FontId::proportional(13.0), super::extras::col(self.theme.colors.weak_text));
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
        let loud_l = t01.map_or(0.0, |t| soundview::pulse_k(&view.peaks_l, t));
        let loud_r = t01.map_or(0.0, |t| soundview::pulse_k(&view.peaks_r, t));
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

        // Smooth stereo L/R VU meter ballistics for the right-edge Pro output meter.
        let update_vu = |cur: &mut f32, pk: &mut (f32, f32), target: f32| {
            let rate = if target > *cur { 32.0 } else { 9.5 };
            *cur += (target - *cur) * (1.0 - (-dt * rate).exp());
            if *cur < 0.002 && target <= 0.001 {
                *cur = 0.0;
            }
            if *cur >= pk.0 {
                *pk = (*cur, 0.45);
            } else if pk.1 > 0.0 {
                pk.1 = (pk.1 - dt).max(0.0);
            } else {
                pk.0 = (pk.0 - 0.75 * dt).max(*cur);
            }
        };
        update_vu(&mut self.sounds.fx.vu_l, &mut self.sounds.fx.vu_peak_l, loud_l);
        update_vu(&mut self.sounds.fx.vu_r, &mut self.sounds.fx.vu_peak_r, loud_r);
        let vu_active = self.sounds.fx.vu_l > 0.003 || self.sounds.fx.vu_r > 0.003 || self.sounds.fx.vu_peak_l.0 > 0.003 || self.sounds.fx.vu_peak_r.0 > 0.003;
        let ambient_energy = if active_mode == SoundVisualMode::Reactive {
            self.sounds.fx.vu_l.max(self.sounds.fx.vu_r)
        } else if fx_cfg.pulse {
            self.sounds.fx.vu_l.max(self.sounds.fx.vu_r) * fx_cfg.pulse_strength
        } else {
            0.0
        };

        // Shared Pro-Q studio obsidian backdrop, subtle ambient bloom, axis bar, and meter gutter.
        paint_studio_backdrop(&painter, &rect, &plot_rect, &axis_rect, &meter_rect, accent, ambient_energy);

        let plot_painter = painter.with_clip_rect(plot_rect);
        let hover = resp.hover_pos();
        let total_s = s.seconds().unwrap_or(view.stats.seconds).max(0.001);
        let mut anim_active = false;

        match active_visual {
            SoundVisual::Waveform => {
                paint_time_grid(&plot_painter, &painter, &plot_rect, &axis_rect, total_s, crate::app::extras::col(self.theme.colors.sound_axis_text));
                let (mid, half) = (plot_rect.center().y, plot_rect.height() * 0.5 - 6.0);
                // Subtle studio amplitude reference lines (0 dB, -6 dB, -12 dB, center).
                for (amp, lbl) in [(0.5f32, "-6"), (0.25, "-12")] {
                    let dy = amp * half;
                    let stroke = Stroke::new(1.0, Color32::from_white_alpha(9));
                    plot_painter.line_segment([egui::pos2(plot_rect.left(), mid - dy), egui::pos2(plot_rect.right(), mid - dy)], stroke);
                    plot_painter.line_segment([egui::pos2(plot_rect.left(), mid + dy), egui::pos2(plot_rect.right(), mid + dy)], stroke);
                    plot_painter.text(egui::pos2(plot_rect.right() - 4.0, mid - dy), egui::Align2::RIGHT_CENTER, lbl, egui::FontId::monospace(8.5), crate::app::extras::col(self.theme.colors.sound_trace_dim));
                }
                plot_painter.line_segment([egui::pos2(plot_rect.left(), mid), egui::pos2(plot_rect.right(), mid)], Stroke::new(1.0, Color32::from_white_alpha(26)));

                let head_x = t01.map(|t| plot_rect.left() + t * plot_rect.width());
                let reactive_active = active_mode == SoundVisualMode::Reactive;
                let pulse_on = active_mode == SoundVisualMode::Studio && fx_cfg.pulse && t01.is_some();
                let nyq = view.rate as f32 / 2.0;
                let n = view.peaks.len();
                if n >= 2 {
                    let mut peak_top = Vec::with_capacity(n);
                    let mut peak_bot = Vec::with_capacity(n);
                    let mut peak_cols = Vec::with_capacity(n);
                    let mut rms_top = Vec::with_capacity(n);
                    let mut rms_bot = Vec::with_capacity(n);
                    let mut rms_cols = Vec::with_capacity(n);

                    for pk in 0..n {
                        let frac = (pk as f32 + 0.5) / n as f32;
                        let x = plot_rect.left() + frac * plot_rect.width();
                        let played = head_x.map_or(true, |hx| x <= hx);
                        let prox = head_x.map_or(0.0, |hx| {
                            let d = (x - hx) / 28.0;
                            (-d * d).exp()
                        });
                        let v = view.peaks[pk];
                        let r = view.rms_slices.get(pk).copied().unwrap_or(v * 0.55).min(v);
                        let swell = if (pulse_on || (reactive_active && t01.is_some())) && prox > 0.01 {
                            1.0 + 0.14 * loud * prox
                        } else {
                            1.0
                        };
                        let hp = (v * swell).min(1.0) * half;
                        let hr = (r * swell).min(1.0) * half;

                        let slice_col = if reactive_active {
                            let hz = soundview::live_centroid_hz(&view.spectrogram, view.spec_cols, view.rate, frac);
                            let c = soundview::reactive_rgb(fx_cfg.reactive_palette, base, (v * 0.7 + loud * 0.3).clamp(0.0, 1.0), hz, nyq);
                            Color32::from_rgb(c[0], c[1], c[2])
                        } else {
                            accent
                        };
                        let col = if played {
                            if prox > 0.02 && (pulse_on || (reactive_active && t01.is_some())) {
                                let hot = soundview::pulse_rgb([slice_col.r(), slice_col.g(), slice_col.b()], prox * (0.45 + 0.55 * loud), 0.78);
                                Color32::from_rgb(hot[0], hot[1], hot[2])
                            } else {
                                slice_col
                            }
                        } else {
                            slice_col.gamma_multiply(0.28)
                        };
                        peak_top.push(egui::pos2(x, mid - hp));
                        peak_bot.push(egui::pos2(x, mid + hp));
                        peak_cols.push(col);
                        rms_top.push(egui::pos2(x, mid - hr));
                        rms_bot.push(egui::pos2(x, mid + hr));
                        rms_cols.push(if played { mix_white(col, 0.25) } else { col.gamma_multiply(0.75) });
                    }
                    // Outer peak gradient silhouette + brighter inner RMS core + crisp specular peak outlines.
                    paint_symmetric_ribbon(&plot_painter, &peak_top, &peak_bot, &peak_cols, mid, 0.38, 0.14);
                    paint_symmetric_ribbon(&plot_painter, &rms_top, &rms_bot, &rms_cols, mid, 0.62, 0.34);
                    paint_colored_polyline(&plot_painter, &peak_top, &peak_cols, 1.35, 0.88);
                    paint_colored_polyline(&plot_painter, &peak_bot, &peak_cols, 1.35, 0.88);
                }

                // Hover time scrubber & amplitude badge.
                if let Some(p) = hover.filter(|p| plot_rect.contains(*p)) {
                    let u = ((p.x - plot_rect.left()) / plot_rect.width()).clamp(0.0, 1.0);
                    plot_painter.line_segment([egui::pos2(p.x, plot_rect.top()), egui::pos2(p.x, plot_rect.bottom())], Stroke::new(1.0, Color32::from_white_alpha(36)));
                    let pk_amp = soundview::pulse_k(&view.peaks, u);
                    let pk_db = if pk_amp > 1e-6 { 20.0 * pk_amp.log10() } else { f32::NEG_INFINITY };
                    let text = format!("{}   peak {}", clock(u * total_s), db_text(pk_db));
                    paint_glass_badge(&plot_painter, &plot_rect, &text, accent, p.x < plot_rect.center().x);
                }
            }
            SoundVisual::Spectrogram => {
                if let Some(t) = &tex {
                    plot_painter.image(t.id(), plot_rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                }
                paint_time_grid(&plot_painter, &painter, &plot_rect, &axis_rect, total_s, crate::app::extras::col(self.theme.colors.sound_axis_text));
                let nyq = view.rate as f32 / 2.0;
                for f in [1000.0f32, 2000.0, 5000.0, 10000.0, 15000.0, 20000.0] {
                    if f < nyq {
                        let y = plot_rect.bottom() - f / nyq * plot_rect.height();
                        plot_painter.line_segment([egui::pos2(plot_rect.left(), y), egui::pos2(plot_rect.right(), y)], Stroke::new(1.0, Color32::from_white_alpha(18)));
                        plot_painter.text(egui::pos2(plot_rect.right() - 4.0, y - 1.0), egui::Align2::RIGHT_BOTTOM, format!("{}k", (f / 1000.0) as u32), egui::FontId::monospace(9.0), Color32::from_white_alpha(150));
                    }
                }
                if t01.is_some() && (active_mode == SoundVisualMode::Reactive || (active_mode == SoundVisualMode::Studio && fx_cfg.pulse)) {
                    let strength = if active_mode == SoundVisualMode::Reactive { 0.40 + 0.60 * loud } else { 0.25 + 0.65 * k };
                    plot_painter.rect_stroke(plot_rect, 2.0, Stroke::new(2.0, accent.gamma_multiply(strength * 0.75)), StrokeKind::Inside);
                }
                if let Some(p) = hover.filter(|p| plot_rect.contains(*p)) {
                    let cross = Stroke::new(1.0, Color32::from_white_alpha(40));
                    plot_painter.line_segment([egui::pos2(p.x, plot_rect.top()), egui::pos2(p.x, plot_rect.bottom())], cross);
                    plot_painter.line_segment([egui::pos2(plot_rect.left(), p.y), egui::pos2(plot_rect.right(), p.y)], cross);
                    let u = ((p.x - plot_rect.left()) / plot_rect.width()).clamp(0.0, 1.0);
                    let v = (1.0 - (p.y - plot_rect.top()) / plot_rect.height()).clamp(0.0, 1.0);
                    let f = v * nyq;
                    let col_i = ((u * view.spec_cols as f32) as usize).min(view.spec_cols.saturating_sub(1));
                    let bin_i = ((v * soundview::SPEC_BINS as f32) as usize).min(soundview::SPEC_BINS - 1);
                    let bin_db = view.spectrogram.get(col_i * soundview::SPEC_BINS + bin_i).map_or(soundview::FLOOR_DB, |&val| soundview::FLOOR_DB + val as f32 / 255.0 * -soundview::FLOOR_DB);
                    let note = soundview::freq_to_note(f);
                    let note_s = if note.is_empty() { String::new() } else { format!(" · {note}") };
                    let text = format!("{}   {}{note_s}   {:.1} dB", clock(u * total_s), format_hz(f), bin_db);
                    paint_glass_badge(&plot_painter, &plot_rect, &text, accent, p.x < plot_rect.center().x);
                }
            }
            SoundVisual::Loudness => {
                paint_db_grid(&plot_painter, &plot_rect, true, crate::app::extras::col(self.theme.colors.sound_axis_text));
                paint_time_grid(&plot_painter, &painter, &plot_rect, &axis_rect, total_s, crate::app::extras::col(self.theme.colors.sound_axis_text));
                let n = view.envelope_db.len().max(2);
                let y_of = |d: f32| plot_rect.top() + (d.clamp(soundview::FLOOR_DB, 0.0) / soundview::FLOOR_DB) * plot_rect.height();

                // Reference PEAK and RMS horizontal markers with sleek dark pills so they stay legible over any curve.
                for (ref_db, tag, col) in [
                    (view.stats.peak_db, "PK", Color32::from_rgba_unmultiplied(245, 204, 88, 175)),
                    (view.stats.rms_db, "RMS", Color32::from_rgba_unmultiplied(165, 198, 236, 165)),
                ] {
                    if ref_db.is_finite() && ref_db > soundview::FLOOR_DB + 2.0 {
                        let ry = y_of(ref_db);
                        paint_dashed_hline(&plot_painter, plot_rect.left(), plot_rect.right() - 26.0, ry, 5.0, 4.0, Stroke::new(1.0, col.gamma_multiply(0.65)));
                        let gal = plot_painter.layout_no_wrap(format!("{tag} {ref_db:.1} dB"), egui::FontId::monospace(8.5), col);
                        let pw = gal.size().x + 8.0;
                        let ph = gal.size().y + 3.0;
                        let py = if ry - ph - 2.0 < plot_rect.top() + 2.0 { ry + 2.0 } else { ry - ph - 2.0 };
                        let pill = egui::Rect::from_min_size(egui::pos2(plot_rect.left() + 5.0, py), egui::vec2(pw, ph));
                        plot_painter.rect_filled(pill, 3.0, crate::app::extras::col(self.theme.colors.sound_pill_bg));
                        plot_painter.galley(pill.min + egui::vec2(4.0, 1.5), gal, col);
                    }
                }

                let raw_pts: Vec<egui::Pos2> = view.envelope_db.iter().enumerate().map(|(ek, &d)| egui::pos2(plot_rect.left() + ek as f32 / (n - 1) as f32 * plot_rect.width(), y_of(d))).collect();
                let pts = subdivide_catmull_rom(&raw_pts, 2, plot_rect.top(), plot_rect.bottom());
                let reactive_env = active_mode == SoundVisualMode::Reactive;
                let nyq = view.rate as f32 / 2.0;
                let env_cols = |slice: &[egui::Pos2], dim: f32| -> Vec<Color32> {
                    slice
                        .iter()
                        .map(|p| {
                            let u = ((p.x - plot_rect.left()) / plot_rect.width().max(1.0)).clamp(0.0, 1.0);
                            let lv = (1.0 - (p.y - plot_rect.top()) / plot_rect.height().max(1.0)).clamp(0.0, 1.0);
                            let hz = soundview::live_centroid_hz(&view.spectrogram, view.spec_cols, view.rate, u);
                            let c = soundview::reactive_rgb(fx_cfg.reactive_palette, base, (lv * 0.7 + loud * 0.3).clamp(0.0, 1.0), hz, nyq);
                            Color32::from_rgb(c[0], c[1], c[2]).gamma_multiply(dim)
                        })
                        .collect()
                };
                let head_x = t01.map(|t| plot_rect.left() + t * plot_rect.width());
                if let Some(hx) = head_x {
                    let mut played_pts = Vec::new();
                    let mut unplayed_pts = Vec::new();
                    for &p in &pts {
                        if p.x <= hx {
                            played_pts.push(p);
                        } else {
                            if unplayed_pts.is_empty() && let Some(&last) = played_pts.last() {
                                unplayed_pts.push(last);
                            }
                            unplayed_pts.push(p);
                        }
                    }
                    if played_pts.len() >= 2 {
                        if reactive_env {
                            let cols = env_cols(&played_pts, 1.0);
                            paint_reactive_analyser_fill(&plot_painter, &plot_rect, &played_pts, &cols, 0.34);
                            paint_reactive_pro_curve(&plot_painter, &played_pts, &cols);
                        } else {
                            paint_analyser_fill(&plot_painter, &plot_rect, &played_pts, accent, 0.34);
                            paint_pro_curve(&plot_painter, &played_pts, accent, 1.0);
                        }
                    }
                    if unplayed_pts.len() >= 2 {
                        paint_analyser_fill(&plot_painter, &plot_rect, &unplayed_pts, accent.gamma_multiply(0.45), 0.14);
                        plot_painter.add(egui::Shape::line(unplayed_pts, Stroke::new(1.25, accent.gamma_multiply(0.40))));
                    }
                    if let Some(t) = t01 {
                        let pos_f = t * (n - 1) as f32;
                        let a = (pos_f.floor() as usize).min(n - 1);
                        let b = (a + 1).min(n - 1);
                        let d_at = view.envelope_db[a] * (1.0 - pos_f.fract()) + view.envelope_db[b] * pos_f.fract();
                        let hy = y_of(d_at);
                        let c = egui::pos2(hx, hy);
                        plot_painter.circle_filled(c, 10.0 + 5.0 * loud, accent.gamma_multiply(0.16));
                        plot_painter.circle_filled(c, 5.5 + 2.5 * loud, accent.gamma_multiply(0.32));
                        plot_painter.circle_stroke(c, 4.2, Stroke::new(1.5, accent));
                        plot_painter.circle_filled(c, 2.3, Color32::WHITE);
                    }
                } else if reactive_env {
                    let cols = env_cols(&pts, 1.0);
                    paint_reactive_analyser_fill(&plot_painter, &plot_rect, &pts, &cols, 0.28);
                    paint_reactive_pro_curve(&plot_painter, &pts, &cols);
                } else {
                    paint_analyser_fill(&plot_painter, &plot_rect, &pts, accent, 0.28);
                    paint_pro_curve(&plot_painter, &pts, accent, 0.92);
                }

                if let Some(p) = hover.filter(|p| plot_rect.contains(*p)) {
                    let cross = Stroke::new(1.0, Color32::from_white_alpha(30));
                    plot_painter.line_segment([egui::pos2(p.x, plot_rect.top()), egui::pos2(p.x, plot_rect.bottom())], cross);
                    plot_painter.line_segment([egui::pos2(plot_rect.left(), p.y), egui::pos2(plot_rect.right(), p.y)], cross);
                    let u = ((p.x - plot_rect.left()) / plot_rect.width()).clamp(0.0, 1.0);
                    let pos_f = u * (n - 1) as f32;
                    let a = (pos_f.floor() as usize).min(n - 1);
                    let b = (a + 1).min(n - 1);
                    let env_db = view.envelope_db[a] * (1.0 - pos_f.fract()) + view.envelope_db[b] * pos_f.fract();
                    let ey = y_of(env_db);
                    paint_pro_reticle(&plot_painter, egui::pos2(p.x, ey), accent);
                    let text = format!("{}   level {:.1} dB", clock(u * total_s), env_db);
                    paint_glass_badge(&plot_painter, &plot_rect, &text, accent, p.x < plot_rect.center().x);
                }
            }
            SoundVisual::Spectrum | SoundVisual::Pro => {
                let nyq = view.rate as f32 / 2.0;
                paint_db_grid(&plot_painter, &plot_rect, true, crate::app::extras::col(self.theme.colors.sound_axis_text));
                paint_freq_grid(&plot_painter, &painter, &plot_rect, &axis_rect, nyq);
                // Crisp warm gold 0 dB reference hairline along top edge of plot (Pro-Q signature detail).
                plot_painter.line_segment(
                    [egui::pos2(plot_rect.left(), plot_rect.top() + 0.5), egui::pos2(plot_rect.right(), plot_rect.top() + 0.5)],
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(240, 200, 90, 52)),
                );

                if active_visual == SoundVisual::Pro {
                    anim_active = self.paint_analyser(&plot_rect, &plot_painter, &view, &accent, base, active_mode, loud, t01, playing, dt, &fx_cfg, hover);
                } else {
                    // Live 64-band mastering RTA bars with tilt, 3-stop gradient meshes, soft bloom & glowing peak caps.
                    let (lo, hi) = (20f32.ln(), nyq.max(40.0).ln());
                    let raw = live_curve_eq(&view, t01, LIVE_EQ_BARS, fx_cfg.analyser_tilt);
                    if self.sounds.fx.eq_bars.len() != raw.len() {
                        self.sounds.fx.eq_bars = raw.clone();
                        self.sounds.fx.eq_peaks = raw.iter().map(|&d| (d, 0.0)).collect();
                    }
                    for (idx, &target) in raw.iter().enumerate() {
                        let cur = &mut self.sounds.fx.eq_bars[idx];
                        let rate = if target > *cur { 32.0 } else { 10.5 };
                        *cur += (target - *cur) * (1.0 - (-dt * rate).exp());
                        if (*cur - target).abs() > 0.12 {
                            anim_active = true;
                        } else {
                            *cur = target;
                        }
                        let (pk, hold) = &mut self.sounds.fx.eq_peaks[idx];
                        if *cur >= *pk {
                            *pk = *cur;
                            *hold = 0.35;
                        } else if *hold > 0.0 {
                            *hold = (*hold - dt).max(0.0);
                            anim_active = true;
                        } else {
                            *pk = (*pk - 20.0 * dt).max(*cur);
                            if *pk > *cur + 0.12 {
                                anim_active = true;
                            }
                        }
                    }
                    let nb = self.sounds.fx.eq_bars.len().max(1);
                    let bw = plot_rect.width() / nb as f32;
                    let reactive_bars = active_mode == SoundVisualMode::Reactive;
                    let hovered_bar = hover.filter(|p| plot_rect.contains(*p)).map(|p| (((p.x - plot_rect.left()) / bw) as usize).min(nb - 1));
                    for (bk, &d) in self.sounds.fx.eq_bars.iter().enumerate() {
                        let top = plot_rect.top() + (d.clamp(soundview::FLOOR_DB, 0.0) / soundview::FLOOR_DB) * plot_rect.height();
                        let x0 = plot_rect.left() + bk as f32 * bw + 0.9;
                        let x1 = (plot_rect.left() + (bk + 1) as f32 * bw - 0.9).max(x0 + 1.0);
                        let bar_rect = egui::Rect::from_min_max(egui::pos2(x0, top), egui::pos2(x1, plot_rect.bottom()));
                        let level01 = ((d - soundview::FLOOR_DB) / -soundview::FLOOR_DB).clamp(0.0, 1.0);
                        let bar_col = if reactive_bars {
                            let f_band = (lo + (hi - lo) * (bk as f32 + 0.5) / nb as f32).exp();
                            let c = soundview::reactive_rgb(fx_cfg.reactive_palette, base, (level01 * 0.72 + loud * 0.28).clamp(0.0, 1.0), f_band, nyq);
                            Color32::from_rgb(c[0], c[1], c[2])
                        } else {
                            accent
                        };
                        let is_hov = hovered_bar == Some(bk);
                        if bar_rect.height() > 1.0 {
                            // Soft outer glow behind energetic bars.
                            if level01 > 0.35 || is_hov {
                                let glow_rect = bar_rect.expand2(egui::vec2(1.4, 2.0));
                                plot_painter.rect_filled(glow_rect, 2.0, bar_col.gamma_multiply(if is_hov { 0.24 } else { 0.10 * level01 }));
                            }
                            paint_gradient_bar(&plot_painter, bar_rect, bar_col, if is_hov { 1.0 } else { 0.88 });
                            plot_painter.line_segment([egui::pos2(x0, top + 0.6), egui::pos2(x1, top + 0.6)], Stroke::new(1.4, mix_white(bar_col, 0.65)));
                        }
                        let pk_top = plot_rect.top() + (self.sounds.fx.eq_peaks[bk].0.clamp(soundview::FLOOR_DB, 0.0) / soundview::FLOOR_DB) * plot_rect.height();
                        if pk_top < top - 1.5 {
                            plot_painter.line_segment([egui::pos2(x0, pk_top), egui::pos2(x1, pk_top)], Stroke::new(3.2, bar_col.gamma_multiply(0.28)));
                            plot_painter.line_segment([egui::pos2(x0 + 0.3, pk_top), egui::pos2(x1 - 0.3, pk_top)], Stroke::new(1.3, Color32::from_white_alpha(205)));
                        }
                    }
                    // Pro hover crosshair & glass readout for Spectrum bars.
                    if let (Some(p), Some(bk)) = (hover.filter(|p| plot_rect.contains(*p)), hovered_bar) {
                        let cross = Stroke::new(1.0, Color32::from_white_alpha(26));
                        plot_painter.line_segment([egui::pos2(p.x, plot_rect.top()), egui::pos2(p.x, plot_rect.bottom())], cross);
                        plot_painter.line_segment([egui::pos2(plot_rect.left(), p.y), egui::pos2(plot_rect.right(), p.y)], cross);
                        let f = (lo + (hi - lo) * (bk as f32 + 0.5) / nb as f32).exp();
                        let note = soundview::freq_to_note(f);
                        let note_s = if note.is_empty() { String::new() } else { format!(" · {note}") };
                        let text = format!("{}{note_s}   {:.1} dB   pk {:.1} dB", format_hz(f), self.sounds.fx.eq_bars[bk], self.sounds.fx.eq_peaks[bk].0);
                        paint_glass_badge(&plot_painter, &plot_rect, &text, accent, p.x < plot_rect.center().x);
                    }
                }
            }
        }

        // Glowing scan & playhead across the plot (on Spectrum/Pro, only the bottom luminous progress rail runs so it doesn't cross the Hz axis).
        let is_time_plot = !matches!(active_visual, SoundVisual::Spectrum | SoundVisual::Pro);
        if is_time_plot && hover.is_some_and(|p| plot_rect.contains(p)) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if let Some(len) = s.seconds().filter(|l| *l > 0.0) {
            if let Some(t) = t01 {
                let x = plot_rect.left() + t * plot_rect.width();
                let tail_w = ((fx_cfg.scan_fade_s / len.max(0.1)).clamp(0.05, 0.36) * plot_rect.width() * (0.68 + 0.52 * loud)).clamp(20.0, plot_rect.width() * 0.42);
                let visible = active_mode != SoundVisualMode::Reactive || loud > 0.01;
                if fx_cfg.glow_scan && visible {
                    paint_glow_scan(&plot_painter, &plot_rect, x, tail_w, accent, 0.78 + 0.22 * loud, is_time_plot);
                }
                if is_time_plot {
                    paint_playhead(&plot_painter, &plot_rect, x, accent, visible);
                }
            } else if let Some((stop_t, fade)) = stop_fade {
                let x = plot_rect.left() + stop_t * plot_rect.width();
                let tail_w = ((fx_cfg.scan_fade_s / len.max(0.1)).clamp(0.05, 0.36) * plot_rect.width()).clamp(20.0, plot_rect.width() * 0.42);
                paint_glow_scan(&plot_painter, &plot_rect, x, tail_w, accent, fade, is_time_plot);
                if is_time_plot {
                    for (gw, m) in [(20.0, 0.09), (9.0, 0.22), (2.5, 0.55)] {
                        plot_painter.line_segment([egui::pos2(x, plot_rect.top()), egui::pos2(x, plot_rect.bottom())], Stroke::new(gw, accent.gamma_multiply(m * fade)));
                    }
                }
            }
            if is_time_plot && resp.clicked() && playing {
                if let Some(p) = resp.interact_pointer_pos().filter(|p| plot_rect.contains(*p)) {
                    let seek_s = ((p.x - plot_rect.left()) / plot_rect.width()).clamp(0.0, 1.0) * len;
                    self.sounds.audio.seek(Duration::from_secs_f32(seek_s));
                }
            }
        }

        // Right-edge FabFilter Pro-Q style stereo L/R output level meter.
        paint_stereo_meter(&painter, &meter_rect, &axis_rect, self.sounds.fx.vu_l, self.sounds.fx.vu_r, self.sounds.fx.vu_peak_l.0, self.sounds.fx.vu_peak_r.0);

        // Crisp top inner specular rim & recessed studio glass frame over everything.
        painter.line_segment([egui::pos2(rect.left() + 5.0, rect.top() + 0.75), egui::pos2(rect.right() - 5.0, rect.top() + 0.75)], Stroke::new(1.0, Color32::from_white_alpha(26)));
        painter.rect_stroke(rect, 5.0, Stroke::new(1.0, Color32::from_white_alpha(24)), StrokeKind::Inside);

        if playing || self.sounds.fx.stop_at.is_some() || !self.sounds.trail.is_empty() || anim_active || vu_active {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        }
    }
}

impl App {
    /// Pro analyser: smooth mastering RTA with perceptual tilt, spline curves, average reference trace,
    /// multi-stop gradient fill, multi-pass glow, peak hold + musical note badge, fading trail, and hover crosshair.
    /// Returns `true` while curve ballistics or peak holds are still settling.
    #[allow(clippy::too_many_arguments)]
    fn paint_analyser(
        &mut self,
        rect: &egui::Rect,
        painter: &egui::Painter,
        view: &View,
        accent: &Color32,
        base: [u8; 3],
        mode: SoundVisualMode,
        loud: f32,
        t01: Option<f32>,
        playing: bool,
        dt: f32,
        fx_cfg: &settings::SoundFx,
        hover: Option<egui::Pos2>,
    ) -> bool {
        let nyq = view.rate as f32 / 2.0;
        let (lo, hi) = (20f32.ln(), nyq.max(40.0).ln());
        let raw_bands = live_curve_opt(view, t01, fx_cfg.analyser_tilt);
        if raw_bands.is_empty() {
            return false;
        }
        let n = raw_bands.len().max(1);

        // Smooth attack/release ballistics so live playback glides like a hardware/Pro-Q RTA.
        let mut anim = false;
        if self.sounds.fx.pro_curve.len() != n {
            self.sounds.fx.pro_curve = raw_bands.clone();
        } else {
            for (cur, &target) in self.sounds.fx.pro_curve.iter_mut().zip(raw_bands.iter()) {
                let rate = if target > *cur { 30.0 } else { 10.0 };
                *cur += (target - *cur) * (1.0 - (-dt * rate).exp());
                if (*cur - target).abs() > 0.12 {
                    anim = true;
                } else {
                    *cur = target;
                }
            }
        }
        let bands = &self.sounds.fx.pro_curve;
        let y_of = |d: f32| rect.top() + (d.clamp(soundview::FLOOR_DB, 0.0) / soundview::FLOOR_DB) * rect.height();
        let x_of = |b: usize, len: usize| {
            let len = len.max(1);
            rect.left() + (b as f32 + 0.5) / len as f32 * rect.width()
        };
        let freq_at_u = |u: f32| (lo + (hi - lo) * u.clamp(0.0, 1.0)).exp();

        let ctrl_pts: Vec<egui::Pos2> = bands.iter().enumerate().map(|(b, &d)| egui::pos2(x_of(b, n), y_of(d))).collect();
        let pts = subdivide_catmull_rom(&ctrl_pts, 2, rect.top(), rect.bottom());
        let reactive = mode == SoundVisualMode::Reactive;

        // Layer 1: Subtle translucent silver-white average reference spectrum underneath while playing (Pro-Q Pre+Post look).
        if t01.is_some() {
            let avg_bands = tilted_curve(&soundview::resample_db(&view.spectrum_db, n), nyq, fx_cfg.analyser_tilt);
            let avg_ctrl: Vec<egui::Pos2> = avg_bands.iter().enumerate().map(|(b, &d)| egui::pos2(x_of(b, n), y_of(d))).collect();
            let avg_pts = subdivide_catmull_rom(&avg_ctrl, 2, rect.top(), rect.bottom());
            paint_analyser_fill(painter, rect, &avg_pts, Color32::from_rgb(190, 194, 210), 0.11);
            painter.add(egui::Shape::line(avg_pts, Stroke::new(0.95, Color32::from_white_alpha(46))));
        }

        // Layer 2: Smooth fading history curves under the live curve.
        if fx_cfg.analyser_trail {
            if playing && t01.is_some() {
                self.sounds.trail.push((bands.clone(), 0));
                if self.sounds.trail.len() > LIVE_TRAIL {
                    self.sounds.trail.remove(0);
                }
            }
            for (old, age) in &self.sounds.trail {
                let frac = 1.0 - *age as f32 / (LIVE_TRAIL as f32 * 1.9);
                let a = frac.clamp(0.0, 1.0).powi(2) * 0.26;
                if a <= 0.008 {
                    continue;
                }
                let op_ctrl: Vec<egui::Pos2> = old.iter().enumerate().map(|(b, &d)| egui::pos2(x_of(b, old.len()), y_of(d))).collect();
                let op = subdivide_catmull_rom(&op_ctrl, 2, rect.top(), rect.bottom());
                if reactive {
                    let cols = reactive_point_colors(&op, rect, fx_cfg.reactive_palette, base, loud, lo, hi, nyq);
                    paint_colored_polyline(painter, &op, &cols, 1.15, a);
                } else {
                    painter.add(egui::Shape::line(op, Stroke::new(1.15, accent.gamma_multiply(a))));
                }
            }
            for (_, age) in self.sounds.trail.iter_mut() {
                *age = age.saturating_add(1);
            }
            self.sounds.trail.retain(|(_, age)| (*age as usize) < LIVE_TRAIL * 2);
        } else {
            self.sounds.trail.clear();
        }

        // Layer 3 & 4: Glassy 3-stop vertical gradient fill + 4-pass Pro-Q luminous curve stroke.
        if reactive {
            let cols = reactive_point_colors(&pts, rect, fx_cfg.reactive_palette, base, loud, lo, hi, nyq);
            if fx_cfg.analyser_fill > 0.005 {
                paint_reactive_analyser_fill(painter, rect, &pts, &cols, fx_cfg.analyser_fill);
            }
            paint_reactive_pro_curve(painter, &pts, &cols);
        } else {
            if fx_cfg.analyser_fill > 0.005 {
                paint_analyser_fill(painter, rect, &pts, *accent, fx_cfg.analyser_fill);
            }
            paint_pro_curve(painter, &pts, *accent, 1.0);
        }

        // Layer 5: Latched peak-hold spline envelope + glowing Pro-Q peak reticle & musical note badge.
        let mut held_peak_at: Option<f32> = None;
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
                        anim = true;
                    } else {
                        *h = d;
                        *age = 0;
                    }
                }
            }
            let h_ctrl: Vec<egui::Pos2> = held.iter().enumerate().map(|(b, &(d, _))| egui::pos2(x_of(b, n), y_of(d))).collect();
            let hpts = subdivide_catmull_rom(&h_ctrl, 2, rect.top(), rect.bottom());
            painter.add(egui::Shape::line(hpts.clone(), Stroke::new(2.6, accent.gamma_multiply(0.22))));
            painter.add(egui::Shape::line(hpts, Stroke::new(1.0, Color32::from_white_alpha(138))));

            if let Some(p) = hover.filter(|p| rect.contains(*p)) {
                let u = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                let bi = ((u * n as f32) as usize).min(n - 1);
                held_peak_at = Some(held[bi].0);
            }

            if let Some((bi, _)) = held.iter().enumerate().max_by(|a, b| a.1.0.total_cmp(&b.1.0)) {
                let peak_db = held[bi].0;
                if peak_db > soundview::FLOOR_DB + 6.0 {
                    let (hx, hy) = (x_of(bi, n), y_of(peak_db));
                    let f = freq_at_u((bi as f32 + 0.5) / n as f32);
                    let peak_col = if reactive {
                        let lv = ((peak_db - soundview::FLOOR_DB) / -soundview::FLOOR_DB).clamp(0.0, 1.0);
                        let c = soundview::reactive_rgb(fx_cfg.reactive_palette, base, (lv * 0.7 + loud * 0.3).clamp(0.0, 1.0), f, nyq);
                        Color32::from_rgb(c[0], c[1], c[2])
                    } else {
                        *accent
                    };
                    // Subtle vertical drop guide + Pro-Q glowing concentric peak node.
                    painter.line_segment([egui::pos2(hx, hy + 5.0), egui::pos2(hx, rect.bottom())], Stroke::new(1.0, peak_col.gamma_multiply(0.20)));
                    painter.circle_filled(egui::pos2(hx, hy), 9.5, peak_col.gamma_multiply(0.14));
                    painter.circle_filled(egui::pos2(hx, hy), 5.5, peak_col.gamma_multiply(0.32));
                    painter.circle_stroke(egui::pos2(hx, hy), 3.8, Stroke::new(1.5, Color32::from_white_alpha(235)));
                    painter.circle_filled(egui::pos2(hx, hy), 2.3, peak_col);

                    let note = soundview::freq_to_note(f);
                    let note_s = if note.is_empty() { String::new() } else { format!(" · {note}") };
                    let tag_txt = format!("{}{note_s}   {peak_db:.1} dB", format_hz(f));
                    let font_id = egui::FontId::monospace(9.5);
                    let gal = painter.layout_no_wrap(tag_txt, font_id, Color32::from_white_alpha(238));
                    let pill_w = gal.size().x + 12.0;
                    let pill_h = gal.size().y + 5.0;
                    let pill_x = (hx - pill_w * 0.5).clamp(rect.left() + 4.0, rect.right() - pill_w - 28.0);
                    let pill_y = (hy - pill_h - 9.0).max(rect.top() + 4.0);
                    let pill_rect = egui::Rect::from_min_size(egui::pos2(pill_x, pill_y), egui::vec2(pill_w, pill_h));

                    painter.rect_filled(pill_rect, 4.0, Color32::from_rgba_unmultiplied(12, 12, 18, 224));
                    painter.rect_stroke(pill_rect, 4.0, Stroke::new(1.0, Color32::from_white_alpha(30)), StrokeKind::Inside);
                    painter.line_segment([egui::pos2(pill_rect.left() + 3.0, pill_rect.top() + 0.75), egui::pos2(pill_rect.right() - 3.0, pill_rect.top() + 0.75)], Stroke::new(1.5, peak_col.gamma_multiply(0.85)));
                    painter.galley(pill_rect.min + egui::vec2(6.0, 2.5), gal, Color32::from_white_alpha(238));
                }
            }
        } else {
            self.sounds.held = None;
        }

        // Layer 6: Pro-Q style hover crosshair + snapped reticle + floating dark glass HUD readout.
        if let Some(p) = hover.filter(|p| rect.contains(*p)) {
            let cross = Stroke::new(1.0, Color32::from_white_alpha(28));
            painter.line_segment([egui::pos2(p.x, rect.top()), egui::pos2(p.x, rect.bottom())], cross);
            painter.line_segment([egui::pos2(rect.left(), p.y), egui::pos2(rect.right(), p.y)], cross);

            let u = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            let f = freq_at_u(u);
            let bi_f = u * (n - 1) as f32;
            let a = (bi_f.floor() as usize).min(n - 1);
            let b = (a + 1).min(n - 1);
            let live_db = bands[a] * (1.0 - bi_f.fract()) + bands[b] * bi_f.fract();
            let curve_y = y_of(live_db);
            let node_col = if reactive {
                let lv = ((live_db - soundview::FLOOR_DB) / -soundview::FLOOR_DB).clamp(0.0, 1.0);
                let c = soundview::reactive_rgb(fx_cfg.reactive_palette, base, (lv * 0.7 + loud * 0.3).clamp(0.0, 1.0), f, nyq);
                Color32::from_rgb(c[0], c[1], c[2])
            } else {
                *accent
            };
            paint_pro_reticle(painter, egui::pos2(p.x, curve_y), node_col);

            let cursor_db = ((p.y - rect.top()) / rect.height()).clamp(0.0, 1.0) * soundview::FLOOR_DB;
            let note = soundview::freq_to_note(f);
            let note_s = if note.is_empty() { String::new() } else { format!(" · {note}") };
            let readout = match held_peak_at {
                Some(pk) if pk > live_db + 0.5 => format!("{}{note_s}   {cursor_db:.1} dB   live {live_db:.1} dB   pk {pk:.1} dB", format_hz(f)),
                _ => format!("{}{note_s}   {cursor_db:.1} dB   live {live_db:.1} dB", format_hz(f)),
            };
            paint_glass_badge(painter, rect, &readout, node_col, p.x < rect.center().x);
        }
        anim
    }
}

/// Applies Pro-Q perceptual tilt across a log-spaced band curve from 20 Hz to `nyq`.
fn tilted_curve(raw: &[f32], nyq: f32, tilt_db_per_oct: f32) -> Vec<f32> {
    if tilt_db_per_oct.abs() <= 1e-4 || raw.is_empty() {
        return raw.to_vec();
    }
    let n = raw.len();
    let (lo, hi) = (20f32.ln(), nyq.max(40.0).ln());
    raw.iter()
        .enumerate()
        .map(|(b, &d)| {
            let f = (lo + (hi - lo) * (b as f32 + 0.5) / n as f32).exp();
            soundview::apply_tilt_db(d, f, tilt_db_per_oct)
        })
        .collect()
}

/// The curve at the playhead, or the time-averaged spectrum resampled to `LIVE_BANDS` when stopped.
fn live_curve_opt(view: &View, t01: Option<f32>, tilt: f32) -> Vec<f32> {
    let raw = t01.map_or_else(|| soundview::resample_db(&view.spectrum_db, soundview::LIVE_BANDS), |t| soundview::live_curve(&view.spectrogram, view.spec_cols, view.rate, t));
    tilted_curve(&raw, view.rate as f32 / 2.0, tilt)
}

/// Live EQ curve resampled to `bars` for the `Spectrum` bar visualiser.
fn live_curve_eq(view: &View, t01: Option<f32>, bars: usize, tilt: f32) -> Vec<f32> {
    soundview::resample_db(&live_curve_opt(view, t01, tilt), bars)
}

fn format_hz(f: f32) -> String {
    if f >= 10000.0 {
        format!("{:.1} kHz", f / 1000.0)
    } else if f >= 1000.0 {
        format!("{:.2} kHz", f / 1000.0)
    } else {
        format!("{:.0} Hz", f)
    }
}

fn mix_white(c: Color32, k: f32) -> Color32 {
    let k = k.clamp(0.0, 1.0);
    let lerp = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * k).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgba_unmultiplied(lerp(c.r(), 255), lerp(c.g(), 255), lerp(c.b(), 255), c.a())
}

/// Catmull-Rom cubic spline subdivision for silky Pro-Q curve rendering (clamped to `[min_y, max_y]` to avoid overshoot).
fn subdivide_catmull_rom(pts: &[egui::Pos2], steps: usize, min_y: f32, max_y: f32) -> Vec<egui::Pos2> {
    if pts.len() < 3 || steps <= 1 {
        return pts.to_vec();
    }
    let mut out = Vec::with_capacity((pts.len() - 1) * steps + 1);
    let last = pts.len() - 1;
    for i in 0..last {
        let p0 = pts[i.saturating_sub(1)];
        let p1 = pts[i];
        let p2 = pts[i + 1];
        let p3 = pts[(i + 2).min(last)];
        for s in 0..steps {
            let t = s as f32 / steps as f32;
            let t2 = t * t;
            let t3 = t2 * t;
            let x = p1.x + (p2.x - p1.x) * t;
            let y = 0.5
                * ((2.0 * p1.y)
                    + (-p0.y + p2.y) * t
                    + (2.0 * p0.y - 5.0 * p1.y + 4.0 * p2.y - p3.y) * t2
                    + (-p0.y + 3.0 * p1.y - 3.0 * p2.y + p3.y) * t3);
            out.push(egui::pos2(x, y.clamp(min_y, max_y)));
        }
    }
    out.push(pts[last]);
    out
}

/// Deep matte obsidian Pro-Q studio backdrop, subtle ambient radial lift, axis strip, and meter housing.
fn paint_studio_backdrop(painter: &egui::Painter, rect: &egui::Rect, plot: &egui::Rect, axis: &egui::Rect, meter: &egui::Rect, accent: Color32, energy: f32) {
    // Base rounded shell.
    painter.rect_filled(*rect, 5.0, Color32::from_rgb(12, 12, 17));
    // Vertical obsidian studio gradient inside the plot area.
    let top_col = Color32::from_rgb(23, 22, 31);
    let mid_col = Color32::from_rgb(17, 16, 23);
    let bot_col = Color32::from_rgb(11, 11, 16);
    let mid_y = plot.top() + plot.height() * 0.45;
    let mut bg = egui::epaint::Mesh::default();
    bg.colored_vertex(egui::pos2(plot.left(), plot.top()), top_col);
    bg.colored_vertex(egui::pos2(plot.right(), plot.top()), top_col);
    bg.colored_vertex(egui::pos2(plot.left(), mid_y), mid_col);
    bg.colored_vertex(egui::pos2(plot.right(), mid_y), mid_col);
    bg.colored_vertex(egui::pos2(plot.left(), plot.bottom()), bot_col);
    bg.colored_vertex(egui::pos2(plot.right(), plot.bottom()), bot_col);
    bg.add_triangle(0, 1, 2);
    bg.add_triangle(1, 3, 2);
    bg.add_triangle(2, 3, 4);
    bg.add_triangle(3, 5, 4);
    painter.add(egui::Shape::mesh(bg));

    // Smooth band-free radial studio spotlight mesh, gently breathing with live audio energy.
    let plot_clip = painter.with_clip_rect(*plot);
    let center = egui::pos2(plot.center().x, plot.top() + plot.height() * 0.44);
    let rx = plot.width() * 0.44;
    let ry = plot.height() * 0.72;
    let glow_a = (0.06 + 0.11 * energy.clamp(0.0, 1.0)).clamp(0.0, 0.20);
    let mut spot = egui::epaint::Mesh::default();
    spot.colored_vertex(center, accent.gamma_multiply(glow_a));
    const SEGS: usize = 32;
    for s in 0..SEGS {
        let ang = (s as f32 / SEGS as f32) * std::f32::consts::TAU;
        spot.colored_vertex(egui::pos2(center.x + ang.cos() * rx, center.y + ang.sin() * ry), Color32::TRANSPARENT);
    }
    for s in 0..SEGS as u32 {
        spot.add_triangle(0, 1 + s, 1 + ((s + 1) % SEGS as u32));
    }
    plot_clip.add(egui::Shape::mesh(spot));

    // Sleek recessed footer axis bar & right stereo meter bay.
    painter.rect_filled(*axis, 0.0, Color32::from_rgb(9, 9, 14));
    painter.rect_filled(*meter, 0.0, Color32::from_rgb(10, 10, 15));
    painter.line_segment([egui::pos2(plot.left(), axis.top()), egui::pos2(plot.right(), axis.top())], Stroke::new(1.0, Color32::from_white_alpha(20)));
    painter.line_segment([egui::pos2(meter.left(), meter.top()), egui::pos2(meter.left(), meter.bottom())], Stroke::new(1.0, Color32::from_white_alpha(22)));
}

/// Pro-Q logarithmic octave/decade frequency grid (subtle minor ticks + crisp major lines & footer labels).
fn paint_freq_grid(plot_painter: &egui::Painter, full_painter: &egui::Painter, plot: &egui::Rect, axis: &egui::Rect, nyq: f32) {
    let (lo, hi) = (20f32.ln(), nyq.max(40.0).ln());
    let x_of = |f: f32| plot.left() + (f.ln() - lo) / (hi - lo) * plot.width();
    let minor = Stroke::new(1.0, Color32::from_white_alpha(8));
    let major = Stroke::new(1.0, Color32::from_white_alpha(19));

    for f in [30.0f32, 40.0, 60.0, 70.0, 80.0, 90.0, 300.0, 400.0, 600.0, 700.0, 800.0, 900.0, 3000.0, 4000.0, 6000.0, 7000.0, 8000.0, 9000.0, 15000.0] {
        if f < nyq {
            let x = x_of(f);
            plot_painter.line_segment([egui::pos2(x, plot.top()), egui::pos2(x, plot.bottom())], minor);
        }
    }
    let majors: [(f32, &str); 10] = [
        (20.0, "20"),
        (50.0, "50"),
        (100.0, "100"),
        (200.0, "200"),
        (500.0, "500"),
        (1000.0, "1k"),
        (2000.0, "2k"),
        (5000.0, "5k"),
        (10000.0, "10k"),
        (20000.0, "20k"),
    ];
    let mut last_label_right = plot.left() - 10.0;
    for (f, lbl) in majors {
        if f >= nyq {
            continue;
        }
        let x = x_of(f);
        if f > 22.0 {
            plot_painter.line_segment([egui::pos2(x, plot.top()), egui::pos2(x, plot.bottom())], major);
        }
        full_painter.line_segment([egui::pos2(x, axis.top()), egui::pos2(x, axis.top() + 3.0)], Stroke::new(1.0, Color32::from_white_alpha(38)));
        let align = if f <= 22.0 {
            egui::Align2::LEFT_CENTER
        } else if x > plot.right() - 18.0 {
            egui::Align2::RIGHT_CENTER
        } else {
            egui::Align2::CENTER_CENTER
        };
        let lx = if f <= 22.0 { plot.left() + 4.0 } else { x };
        if lx - 14.0 > last_label_right || f <= 22.0 {
            full_painter.text(egui::pos2(lx, axis.center().y + 0.5), align, lbl, egui::FontId::monospace(9.5), Color32::from_rgb(138, 138, 152));
            last_label_right = lx + 14.0;
        }
    }
}

/// Clean horizontal dB grid (`0` to `-90` every 10 dB) with Pro-Q style right-aligned grey dB numerals.
fn paint_db_grid(plot_painter: &egui::Painter, plot: &egui::Rect, show_labels: bool, axis_color: Color32) {
    let major = Stroke::new(1.0, Color32::from_white_alpha(17));
    let minor = Stroke::new(1.0, Color32::from_white_alpha(8));
    for step in 1..9 {
        let d = -(step as f32) * 10.0;
        let y = plot.top() + (d / soundview::FLOOR_DB) * plot.height();
        let is_major = step % 2 == 0;
        plot_painter.line_segment([egui::pos2(plot.left(), y), egui::pos2(plot.right(), y)], if is_major { major } else { minor });
        if show_labels && (is_major || plot.height() > 185.0) {
            plot_painter.text(
                egui::pos2(plot.right() - 4.0, y),
                egui::Align2::RIGHT_CENTER,
                format!("{}", d as i32),
                egui::FontId::monospace(8.5),
                axis_color,
            );
        }
    }
    if show_labels {
        plot_painter.text(egui::pos2(plot.right() - 4.0, plot.top() + 3.0), egui::Align2::RIGHT_TOP, "0", egui::FontId::monospace(8.5), Color32::from_rgb(218, 186, 98));
    }
}

/// Clean time grid & bottom axis timestamps for time-domain plots (`Waveform`, `Spectrogram`, `Loudness`).
fn paint_time_grid(plot_painter: &egui::Painter, full_painter: &egui::Painter, plot: &egui::Rect, axis: &egui::Rect, total_s: f32, axis_color: Color32) {
    let divs = ((plot.width() / 110.0).round() as usize).clamp(3, 10);
    let minor = Stroke::new(1.0, Color32::from_white_alpha(12));
    for k in 0..=divs {
        let u = k as f32 / divs as f32;
        let x = plot.left() + u * plot.width();
        if k > 0 && k < divs {
            plot_painter.line_segment([egui::pos2(x, plot.top()), egui::pos2(x, plot.bottom())], minor);
        }
        full_painter.line_segment([egui::pos2(x, axis.top()), egui::pos2(x, axis.top() + 3.0)], Stroke::new(1.0, Color32::from_white_alpha(36)));
        let t = u * total_s;
        let txt = if total_s >= 10.0 { format!("{}:{:02}", (t as u64) / 60, (t as u64) % 60) } else { format!("{t:.2}s") };
        let (align, lx) = if k == 0 {
            (egui::Align2::LEFT_CENTER, plot.left() + 4.0)
        } else if k == divs {
            (egui::Align2::RIGHT_CENTER, plot.right() - 4.0)
        } else {
            (egui::Align2::CENTER_CENTER, x)
        };
        full_painter.text(egui::pos2(lx, axis.center().y + 0.5), align, txt, egui::FontId::monospace(9.0), axis_color);
    }
}

/// FabFilter Pro-Q 4 style dual-channel stereo output level meter (emerald -> yellow -> amber -> crimson gradient + peak ticks).
fn paint_stereo_meter(painter: &egui::Painter, meter: &egui::Rect, axis: &egui::Rect, lvl_l: f32, lvl_r: f32, pk_l: f32, pk_r: f32) {
    let pad_x = 5.0;
    let gap = 3.0;
    let bar_w = ((meter.width() - pad_x * 2.0 - gap) * 0.5).max(3.5);
    let top = meter.top() + 6.0;
    let bot = axis.top() - 4.0;
    if bot <= top + 8.0 {
        return;
    }
    let h = bot - top;

    // Subtle dB tick notches along the left side of the meter bay.
    for frac in [0.0f32, 0.15, 0.35, 0.60, 0.85] {
        let y = top + frac * h;
        painter.line_segment([egui::pos2(meter.left() + 1.0, y), egui::pos2(meter.left() + 3.5, y)], Stroke::new(1.0, Color32::from_white_alpha(32)));
    }

    let bars = [
        (meter.left() + pad_x, lvl_l, pk_l, "L"),
        (meter.left() + pad_x + bar_w + gap, lvl_r, pk_r, "R"),
    ];
    for (x0, lv, pk, ch_lbl) in bars {
        let track = egui::Rect::from_min_max(egui::pos2(x0, top), egui::pos2(x0 + bar_w, bot));
        painter.rect_filled(track, 1.5, Color32::from_rgb(17, 17, 24));
        // Subtle recessed hardware LED segment ticks inside the meter channel.
        let seg_step = 4.0;
        let mut sy = bot - seg_step;
        while sy > top + 2.0 {
            painter.line_segment([egui::pos2(x0 + 1.0, sy), egui::pos2(x0 + bar_w - 1.0, sy)], Stroke::new(0.75, Color32::from_white_alpha(9)));
            sy -= seg_step;
        }
        painter.rect_stroke(track, 1.5, Stroke::new(0.75, Color32::from_white_alpha(16)), StrokeKind::Inside);

        // Convert linear peak (0..1) onto a musical meter curve so quiet/mid audio reads clearly.
        let meter_pos = |amp: f32| -> f32 {
            let a = amp.clamp(0.0, 1.0);
            if a <= 1e-4 {
                0.0
            } else {
                let db = (20.0 * a.log10()).clamp(-54.0, 0.0);
                ((db + 54.0) / 54.0).powf(1.35)
            }
        };
        let lv_u = meter_pos(lv);
        if lv_u > 0.005 {
            let fill_top = bot - h * lv_u;
            paint_meter_gradient_bar(painter, x0 + 0.5, x0 + bar_w - 0.5, fill_top, bot, top, bot);
        }
        let pk_u = meter_pos(pk);
        if pk_u > 0.01 {
            let py = bot - h * pk_u;
            let pk_col = if pk_u > 0.90 {
                Color32::from_rgb(255, 84, 72)
            } else if pk_u > 0.72 {
                Color32::from_rgb(250, 212, 78)
            } else {
                Color32::from_rgb(185, 240, 110)
            };
            painter.line_segment([egui::pos2(x0, py), egui::pos2(x0 + bar_w, py)], Stroke::new(1.8, pk_col));
        }
        painter.text(egui::pos2(x0 + bar_w * 0.5, axis.center().y + 0.5), egui::Align2::CENTER_CENTER, ch_lbl, egui::FontId::monospace(8.5), Color32::from_rgb(112, 112, 128));
    }
}

/// Paints a Pro-Q green -> lime -> yellow -> amber -> crimson segmented gradient meter bar from `y_top` down to `y_bot`.
fn paint_meter_gradient_bar(painter: &egui::Painter, x0: f32, x1: f32, y_top: f32, y_bot: f32, full_top: f32, full_bot: f32) {
    const STOPS: [(f32, [u8; 3]); 5] = [
        (0.00, [42, 186, 86]),   // emerald bottom
        (0.55, [118, 214, 58]),  // vibrant green
        (0.76, [232, 214, 56]),  // warm yellow (-12..-6 dB)
        (0.90, [246, 148, 42]),  // amber
        (1.00, [242, 64, 56]),   // crimson clip
    ];
    let color_at = |u: f32| -> Color32 {
        let u = u.clamp(0.0, 1.0);
        let i = STOPS.iter().position(|s| s.0 >= u).unwrap_or(STOPS.len() - 1).max(1);
        let (a, b) = (STOPS[i - 1], STOPS[i]);
        let k = ((u - a.0) / (b.0 - a.0)).clamp(0.0, 1.0);
        let ch = |c: usize| (a.1[c] as f32 + (b.1[c] as f32 - a.1[c] as f32) * k).round() as u8;
        Color32::from_rgb(ch(0), ch(1), ch(2))
    };
    let h = (full_bot - full_top).max(1.0);
    let u_max = ((full_bot - y_top) / h).clamp(0.0, 1.0);
    let mut knots = vec![0.0f32];
    for &(s, _) in &STOPS {
        if s > 0.0 && s < u_max {
            knots.push(s);
        }
    }
    knots.push(u_max);
    let mut mesh = egui::epaint::Mesh::default();
    for &u in &knots {
        let y = (full_bot - u * h).clamp(y_top, y_bot);
        let col = color_at(u);
        mesh.colored_vertex(egui::pos2(x0, y), col);
        mesh.colored_vertex(egui::pos2(x1, y), col);
    }
    for k in 0..knots.len().saturating_sub(1) as u32 {
        let i = k * 2;
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i + 1, i + 3, i + 2);
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// 3-stop glassy vertical gradient fill under a non-convex analyser curve (Pro-Q style).
fn paint_analyser_fill(painter: &egui::Painter, rect: &egui::Rect, pts: &[egui::Pos2], accent: Color32, opacity: f32) {
    if pts.len() < 2 {
        return;
    }
    let op = opacity.clamp(0.0, 0.75);
    let top_col = accent.gamma_multiply((op * 1.15).clamp(0.0, 0.85));
    let mid_col = accent.gamma_multiply((op * 0.42).clamp(0.0, 0.45));
    let bot_col = accent.gamma_multiply((op * 0.04).clamp(0.0, 0.08));
    let mut mesh = egui::epaint::Mesh::default();
    for &p in pts {
        let mid_y = p.y + (rect.bottom() - p.y) * 0.42;
        mesh.colored_vertex(p, top_col);
        mesh.colored_vertex(egui::pos2(p.x, mid_y), mid_col);
        mesh.colored_vertex(egui::pos2(p.x, rect.bottom()), bot_col);
    }
    for k in 0..pts.len() - 1 {
        let i = (k * 3) as u32;
        mesh.add_triangle(i, i + 1, i + 3);
        mesh.add_triangle(i + 1, i + 4, i + 3);
        mesh.add_triangle(i + 1, i + 2, i + 4);
        mesh.add_triangle(i + 2, i + 5, i + 4);
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// 3-stop glassy vertical gradient fill with per-frequency reactive palette vertex colours.
fn paint_reactive_analyser_fill(painter: &egui::Painter, rect: &egui::Rect, pts: &[egui::Pos2], cols: &[Color32], opacity: f32) {
    if pts.len() < 2 || cols.len() != pts.len() {
        return;
    }
    let op = opacity.clamp(0.0, 0.75);
    let mut mesh = egui::epaint::Mesh::default();
    for (&p, &c) in pts.iter().zip(cols.iter()) {
        let mid_y = p.y + (rect.bottom() - p.y) * 0.42;
        mesh.colored_vertex(p, c.gamma_multiply((op * 1.15).clamp(0.0, 0.85)));
        mesh.colored_vertex(egui::pos2(p.x, mid_y), c.gamma_multiply((op * 0.42).clamp(0.0, 0.45)));
        mesh.colored_vertex(egui::pos2(p.x, rect.bottom()), c.gamma_multiply((op * 0.04).clamp(0.0, 0.08)));
    }
    for k in 0..pts.len() - 1 {
        let i = (k * 3) as u32;
        mesh.add_triangle(i, i + 1, i + 3);
        mesh.add_triangle(i + 1, i + 4, i + 3);
        mesh.add_triangle(i + 1, i + 2, i + 4);
        mesh.add_triangle(i + 2, i + 5, i + 4);
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// 4-pass Pro-Q luminous curve stroke (wide atmospheric bloom, inner halo, vivid core, specular highlight).
fn paint_pro_curve(painter: &egui::Painter, pts: &[egui::Pos2], accent: Color32, intensity: f32) {
    if pts.len() < 2 {
        return;
    }
    let k = intensity.clamp(0.2, 1.0);
    painter.add(egui::Shape::line(pts.to_vec(), Stroke::new(7.5, accent.gamma_multiply(0.11 * k))));
    painter.add(egui::Shape::line(pts.to_vec(), Stroke::new(3.6, accent.gamma_multiply(0.32 * k))));
    painter.add(egui::Shape::line(pts.to_vec(), Stroke::new(1.75, accent)));
    painter.add(egui::Shape::line(pts.to_vec(), Stroke::new(0.85, mix_white(accent, 0.75).gamma_multiply(0.82 * k))));
}

/// Per-segment colored multi-pass Pro-Q luminous curve for Reactive mode.
fn paint_reactive_pro_curve(painter: &egui::Painter, pts: &[egui::Pos2], cols: &[Color32]) {
    if pts.len() < 2 || cols.len() != pts.len() {
        return;
    }
    paint_colored_polyline(painter, pts, cols, 7.0, 0.11);
    paint_colored_polyline(painter, pts, cols, 3.4, 0.30);
    paint_colored_polyline(painter, pts, cols, 1.75, 1.0);
    for w in pts.windows(2).zip(cols.windows(2)) {
        let ([a, b], [ca, _]) = (w.0, w.1) else { continue };
        painter.line_segment([*a, *b], Stroke::new(0.85, mix_white(*ca, 0.78).gamma_multiply(0.75)));
    }
}

fn paint_colored_polyline(painter: &egui::Painter, pts: &[egui::Pos2], cols: &[Color32], width: f32, alpha: f32) {
    for (p, c) in pts.windows(2).zip(cols.windows(2)) {
        painter.line_segment([p[0], p[1]], Stroke::new(width, c[0].gamma_multiply(alpha)));
    }
}

/// Computes per-point reactive palette colours across a frequency plot.
#[allow(clippy::too_many_arguments)]
fn reactive_point_colors(pts: &[egui::Pos2], rect: &egui::Rect, palette: ReactivePalette, base: [u8; 3], loud: f32, lo: f32, hi: f32, nyq: f32) -> Vec<Color32> {
    let w = rect.width().max(1.0);
    let h = rect.height().max(1.0);
    pts.iter()
        .map(|p| {
            let u = ((p.x - rect.left()) / w).clamp(0.0, 1.0);
            let f = (lo + (hi - lo) * u).exp();
            let lv = (1.0 - (p.y - rect.top()) / h).clamp(0.0, 1.0);
            let c = soundview::reactive_rgb(palette, base, (lv * 0.68 + loud * 0.32).clamp(0.0, 1.0), f, nyq);
            Color32::from_rgb(c[0], c[1], c[2])
        })
        .collect()
}

/// 3-stop vertical gradient RTA bar mesh (bright crown -> rich mid body -> translucent base).
fn paint_gradient_bar(painter: &egui::Painter, bar: egui::Rect, col: Color32, intensity: f32) {
    let mid_y = bar.top() + bar.height() * 0.36;
    let c_top = mix_white(col, 0.22).gamma_multiply(0.95 * intensity);
    let c_mid = col.gamma_multiply(0.74 * intensity);
    let c_bot = col.gamma_multiply(0.18 * intensity);
    let mut mesh = egui::epaint::Mesh::default();
    mesh.colored_vertex(egui::pos2(bar.left(), bar.top()), c_top);
    mesh.colored_vertex(egui::pos2(bar.right(), bar.top()), c_top);
    mesh.colored_vertex(egui::pos2(bar.left(), mid_y), c_mid);
    mesh.colored_vertex(egui::pos2(bar.right(), mid_y), c_mid);
    mesh.colored_vertex(egui::pos2(bar.left(), bar.bottom()), c_bot);
    mesh.colored_vertex(egui::pos2(bar.right(), bar.bottom()), c_bot);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    mesh.add_triangle(2, 3, 4);
    mesh.add_triangle(3, 5, 4);
    painter.add(egui::Shape::mesh(mesh));
}

/// Dual-sided symmetric gradient ribbon for studio waveforms (peak outer body + RMS inner core).
fn paint_symmetric_ribbon(painter: &egui::Painter, top: &[egui::Pos2], bot: &[egui::Pos2], cols: &[Color32], mid_y: f32, edge_alpha: f32, center_alpha: f32) {
    if top.len() < 2 || bot.len() != top.len() || cols.len() != top.len() {
        return;
    }
    let mut mesh = egui::epaint::Mesh::default();
    for i in 0..top.len() {
        let c = cols[i];
        mesh.colored_vertex(top[i], c.gamma_multiply(edge_alpha));
        mesh.colored_vertex(egui::pos2(top[i].x, mid_y), c.gamma_multiply(center_alpha));
        mesh.colored_vertex(bot[i], c.gamma_multiply(edge_alpha));
    }
    for k in 0..top.len() - 1 {
        let i = (k * 3) as u32;
        mesh.add_triangle(i, i + 1, i + 3);
        mesh.add_triangle(i + 1, i + 4, i + 3);
        mesh.add_triangle(i + 1, i + 2, i + 4);
        mesh.add_triangle(i + 2, i + 5, i + 4);
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// Glowing Pro-Q tracking reticle snapped onto a curve on hover.
fn paint_pro_reticle(painter: &egui::Painter, center: egui::Pos2, accent: Color32) {
    painter.circle_filled(center, 8.5, accent.gamma_multiply(0.18));
    painter.circle_stroke(center, 4.5, Stroke::new(1.5, accent));
    painter.circle_filled(center, 2.2, Color32::WHITE);
}

/// Sleek dark glass floating HUD badge with glowing top accent rim.
fn paint_glass_badge(painter: &egui::Painter, rect: &egui::Rect, text: &str, accent: Color32, place_right: bool) {
    let font_id = egui::FontId::monospace(10.0);
    let gal = painter.layout_no_wrap(text.to_string(), font_id, Color32::from_white_alpha(232));
    let w = gal.size().x + 14.0;
    let h = gal.size().y + 6.0;
    let x = if place_right { (rect.right() - w - 28.0).max(rect.left() + 6.0) } else { rect.left() + 6.0 };
    let badge = egui::Rect::from_min_size(egui::pos2(x, rect.top() + 6.0), egui::vec2(w, h));
    painter.rect_filled(badge, 4.0, Color32::from_rgba_unmultiplied(11, 11, 17, 224));
    painter.rect_stroke(badge, 4.0, Stroke::new(1.0, Color32::from_white_alpha(32)), StrokeKind::Inside);
    painter.line_segment([egui::pos2(badge.left() + 3.0, badge.top() + 0.75), egui::pos2(badge.right() - 3.0, badge.top() + 0.75)], Stroke::new(1.5, accent.gamma_multiply(0.85)));
    painter.galley(badge.min + egui::vec2(7.0, 3.0), gal, Color32::from_white_alpha(232));
}

/// Crisp dashed horizontal reference line.
fn paint_dashed_hline(painter: &egui::Painter, x0: f32, x1: f32, y: f32, dash: f32, gap: f32, stroke: Stroke) {
    let mut x = x0;
    while x < x1 {
        let end = (x + dash).min(x1);
        painter.line_segment([egui::pos2(x, y), egui::pos2(end, y)], stroke);
        x += dash + gap;
    }
}

/// Precision multi-pass studio playhead needle with sleek top/bottom chevron caps.
fn paint_playhead(painter: &egui::Painter, rect: &egui::Rect, x: f32, accent: Color32, glow: bool) {
    if glow {
        painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], Stroke::new(7.0, accent.gamma_multiply(0.18)));
        painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], Stroke::new(3.0, accent.gamma_multiply(0.62)));
    }
    painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], Stroke::new(1.35, Color32::from_white_alpha(245)));
    painter.add(egui::Shape::convex_polygon(
        vec![egui::pos2(x - 3.5, rect.top()), egui::pos2(x + 3.5, rect.top()), egui::pos2(x, rect.top() + 5.0)],
        Color32::from_white_alpha(240),
        Stroke::NONE,
    ));
    painter.add(egui::Shape::convex_polygon(
        vec![egui::pos2(x - 3.5, rect.bottom()), egui::pos2(x + 3.5, rect.bottom()), egui::pos2(x, rect.bottom() - 5.0)],
        Color32::from_white_alpha(240),
        Stroke::NONE,
    ));
}

/// Feathered exponential horizontal glow scan behind `x_head` + luminous bottom progress rail with leading spark.
fn paint_glow_scan(painter: &egui::Painter, rect: &egui::Rect, x_head: f32, width_px: f32, accent: Color32, alpha: f32, full_height: bool) {
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha <= 0.01 {
        return;
    }
    let x_right = x_head.clamp(rect.left(), rect.right());
    if full_height && x_right > rect.left() {
        let x_left = (x_right - width_px.max(6.0)).max(rect.left());
        let stops: [(f32, f32); 6] = [
            (0.0, 0.0),
            (0.22, 0.025),
            (0.48, 0.08),
            (0.74, 0.19),
            (0.92, 0.34),
            (1.0, 0.48),
        ];
        // Vertically feathered 3-row mesh so the scan beam blooms smoothly through the middle.
        let mid_y = rect.center().y;
        let mut mesh = egui::epaint::Mesh::default();
        for (u, m) in stops {
            let x = x_left + (x_right - x_left) * u;
            let edge_col = accent.gamma_multiply(m * alpha * 0.55);
            let core_col = accent.gamma_multiply(m * alpha);
            mesh.colored_vertex(egui::pos2(x, rect.top()), edge_col);
            mesh.colored_vertex(egui::pos2(x, mid_y), core_col);
            mesh.colored_vertex(egui::pos2(x, rect.bottom()), edge_col);
        }
        for k in 0..stops.len() as u32 - 1 {
            let i = k * 3;
            mesh.add_triangle(i, i + 1, i + 3);
            mesh.add_triangle(i + 1, i + 4, i + 3);
            mesh.add_triangle(i + 1, i + 2, i + 4);
            mesh.add_triangle(i + 2, i + 5, i + 4);
        }
        painter.add(egui::Shape::mesh(mesh));
    }
    // Luminous bottom progress rail + pinpoint spark at the playhead edge.
    if x_right > rect.left() {
        let y = rect.bottom() - 1.25;
        painter.line_segment([egui::pos2(rect.left(), y), egui::pos2(x_right, y)], Stroke::new(5.0, accent.gamma_multiply(0.22 * alpha)));
        painter.line_segment([egui::pos2(rect.left(), y), egui::pos2(x_right, y)], Stroke::new(2.0, accent.gamma_multiply(0.88 * alpha)));
        painter.circle_filled(egui::pos2(x_right, y), 4.5, accent.gamma_multiply(0.32 * alpha));
        painter.circle_filled(egui::pos2(x_right, y), 1.8, Color32::from_white_alpha((235.0 * alpha) as u8));
    }
}
