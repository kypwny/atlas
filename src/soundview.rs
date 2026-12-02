//! What the Sounds tab shows about a sound beyond its header: loudness and spectral figures, a waveform, a loudness envelope, an
//! average spectrum and a spectrogram. Everything is computed from the decoded 16-bit samples.

/// Spectrogram window length (a power of two) and how many frequency rows it gives.
const FFT: usize = 1024;
pub const SPEC_BINS: usize = FFT / 2;
/// Quietest level drawn (dB below full scale).
pub const FLOOR_DB: f32 = -90.0;
/// Number of log-spaced bars of the average spectrum.
pub const SPECTRUM_BARS: usize = 160;
/// Number of points of the live analyser curve.
pub const LIVE_BANDS: usize = 120;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    pub frames: usize,
    pub seconds: f32,
    /// Level of the loudest sample / the whole sound, in dB below full scale (`-inf` for silence).
    pub peak_db: f32,
    pub rms_db: f32,
    /// The spectrum's centre of mass, in Hz.
    pub centroid_hz: f32,
    pub crossings: usize,
    /// Nothing above -80 dB.
    pub silent: bool,
    /// Seconds from the first audible sample until the envelope reaches 90% of the peak.
    pub attack_s: f32,
    /// Seconds of silence (under -60 dB) before and after the sound.
    pub head_s: f32,
    pub tail_s: f32,
}

#[derive(Clone, Debug, Default)]
pub struct View {
    pub stats: Stats,
    /// Largest absolute sample in each of 600 slices, 0..1.
    pub peaks: Vec<f32>,
    /// Per-channel peak envelopes (0..1) for stereo L/R meters; both equal `peaks` for mono sounds.
    pub peaks_l: Vec<f32>,
    pub peaks_r: Vec<f32>,
    /// Per-slice RMS amplitude (0..1) aligned with `peaks` for dual-layer studio waveform rendering.
    pub rms_slices: Vec<f32>,
    /// RMS level of each of 300 slices, in dB (floor at `FLOOR_DB`).
    pub envelope_db: Vec<f32>,
    /// Average level of `SPECTRUM_BARS` log-spaced bands from 20 Hz to Nyquist, in dB (floor at `FLOOR_DB`).
    pub spectrum_db: Vec<f32>,
    /// Spectrogram, `spec_cols` columns of `SPEC_BINS` values (0..255), lowest frequency first within a column.
    pub spectrogram: Vec<u8>,
    pub spec_cols: usize,
    pub rate: u32,
}

fn db(x: f32) -> f32 {
    if x <= 0.0 { f32::NEG_INFINITY } else { 20.0 * x.log10() }
}

/// In-place radix-2 FFT of `n` (a power of two) complex values.
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let ang = -2.0 * std::f32::consts::PI / len as f32;
        let (wr, wi) = (ang.cos(), ang.sin());
        for start in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0f32, 0.0f32);
            for k in 0..len / 2 {
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * cr - im[b] * ci, re[b] * ci + im[b] * cr);
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
                let nr = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = nr;
            }
        }
        len <<= 1;
    }
}

/// A colour for a spectrogram value (0 quiet .. 255 loud): obsidian, cobalt, orchid-magenta, amber, champagne white.
pub fn heat(v: u8) -> [u8; 3] {
    const STOPS: [(f32, [f32; 3]); 6] = [
        (0.0, [9.0, 9.0, 15.0]),
        (0.22, [28.0, 32.0, 108.0]),
        (0.45, [122.0, 36.0, 168.0]),
        (0.68, [224.0, 68.0, 96.0]),
        (0.86, [252.0, 178.0, 52.0]),
        (1.0, [255.0, 248.0, 228.0]),
    ];
    let t = v as f32 / 255.0;
    let i = STOPS.iter().position(|s| s.0 >= t).unwrap_or(STOPS.len() - 1).max(1);
    let (a, b) = (STOPS[i - 1], STOPS[i]);
    let k = ((t - a.0) / (b.0 - a.0)).clamp(0.0, 1.0);
    [0, 1, 2].map(|c| (a.1[c] + (b.1[c] - a.1[c]) * k) as u8)
}

/// Loudness under the playhead: `peaks` holds one amplitude per time slice, `t` is 0..1 through the sound.
pub fn pulse_k(peaks: &[f32], t: f32) -> f32 {
    if peaks.is_empty() {
        return 0.0;
    }
    let i = (t.clamp(0.0, 1.0) * peaks.len() as f32) as usize;
    peaks[i.min(peaks.len() - 1)].clamp(0.0, 1.0)
}

/// The accent pushed toward warm white by `k` (0 quiet .. 1 loud); `strength` caps the push.
/// Session-only colour math: the stored accent never changes.
pub fn pulse_rgb(base: [u8; 3], k: f32, strength: f32) -> [u8; 3] {
    const HOT: [f32; 3] = [255.0, 244.0, 230.0];
    let k = k.clamp(0.0, 1.0) * strength.clamp(0.0, 1.0);
    [0, 1, 2].map(|c| (base[c] as f32 + (HOT[c] - base[c] as f32) * k).round().clamp(0.0, 255.0) as u8)
}

/// Instantaneous spectral centroid (Hz) at time `t` (0..1), read from the nearest spectrogram column.
pub fn live_centroid_hz(spectrogram: &[u8], cols: usize, rate: u32, t: f32) -> f32 {
    if cols == 0 || rate == 0 || spectrogram.len() < cols * SPEC_BINS {
        return 0.0;
    }
    let c = ((t.clamp(0.0, 1.0) * cols as f32) as usize).min(cols - 1);
    let col = &spectrogram[c * SPEC_BINS..(c + 1) * SPEC_BINS];
    let bin_hz = rate as f64 / FFT as f64;
    let (mut num, mut den) = (0.0f64, 0.0f64);
    for (k, &v) in col.iter().enumerate() {
        if v == 0 {
            continue;
        }
        let p = 10f64.powf((v as f64 / 255.0 * -FLOOR_DB as f64 + FLOOR_DB as f64) / 10.0);
        num += k as f64 * bin_hz * p;
        den += p;
    }
    if den > 0.0 { (num / den) as f32 } else { 0.0 }
}

/// Linearly resamples a dB curve (e.g. `spectrum_db` at `SPECTRUM_BARS`) to `len` bands on the same axis.
pub fn resample_db(src: &[f32], len: usize) -> Vec<f32> {
    if src.is_empty() || len == 0 {
        return Vec::new();
    }
    if src.len() == len {
        return src.to_vec();
    }
    if src.len() == 1 || len == 1 {
        return vec![src[0]; len];
    }
    let last = src.len() - 1;
    (0..len)
        .map(|i| {
            let pos = i as f32 * last as f32 / (len - 1) as f32;
            let a = (pos.floor() as usize).min(last);
            let b = (a + 1).min(last);
            let fr = pos - a as f32;
            src[a] * (1.0 - fr) + src[b] * fr
        })
        .collect()
}

/// HSV (0..1) to 8-bit sRGB.
pub fn hsv_rgb(h: f32, s: f32, v: f32) -> [u8; 3] {
    let (h, s, v) = (h.rem_euclid(1.0), s.clamp(0.0, 1.0), v.clamp(0.0, 1.0));
    let i = (h * 6.0).floor() as usize % 6;
    let fr = h * 6.0 - (h * 6.0).floor();
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - fr * s), v * (1.0 - (1.0 - fr) * s));
    let (r, g, b) = match i {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    [(r * 255.0).round() as u8, (g * 255.0).round() as u8, (b * 255.0).round() as u8]
}

fn rgb_to_hsv(rgb: [u8; 3]) -> (f32, f32, f32) {
    let (r, g, b) = (rgb[0] as f32 / 255.0, rgb[1] as f32 / 255.0, rgb[2] as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d <= 1e-6 {
        0.0
    } else if max == r {
        ((g - b) / d).rem_euclid(6.0) / 6.0
    } else if max == g {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - g) / d + 4.0) / 6.0
    };
    let s = if max > 1e-6 { d / max } else { 0.0 };
    (h, s, max)
}

/// Colour for Reactive mode from live loudness (0..1) and spectral centroid (Hz).
pub fn reactive_rgb(palette: crate::settings::ReactivePalette, base: [u8; 3], loud: f32, centroid_hz: f32, nyquist: f32) -> [u8; 3] {
    use crate::settings::ReactivePalette;
    let loud = loud.clamp(0.0, 1.0);
    let lo = 80f32.ln();
    let hi = nyquist.clamp(2000.0, 12000.0).ln();
    let c = if centroid_hz > 0.0 { ((centroid_hz.max(80.0).ln() - lo) / (hi - lo)).clamp(0.0, 1.0) } else { 0.0 };
    match palette {
        ReactivePalette::Spectrum => hsv_rgb(0.02 + c * 0.76, 0.82 - 0.14 * loud, 0.45 + 0.55 * loud),
        ReactivePalette::Thermal => {
            const STOPS: [(f32, [f32; 3]); 5] = [
                (0.0, [48.0, 32.0, 110.0]),
                (0.28, [185.0, 38.0, 95.0]),
                (0.55, [240.0, 110.0, 32.0]),
                (0.82, [255.0, 200.0, 70.0]),
                (1.0, [255.0, 245.0, 220.0]),
            ];
            let t = (0.6 * loud + 0.4 * c).clamp(0.0, 1.0);
            let i = STOPS.iter().position(|s| s.0 >= t).unwrap_or(STOPS.len() - 1).max(1);
            let (a, b) = (STOPS[i - 1], STOPS[i]);
            let k = ((t - a.0) / (b.0 - a.0)).clamp(0.0, 1.0);
            [0, 1, 2].map(|ch| (a.1[ch] + (b.1[ch] - a.1[ch]) * k).round().clamp(0.0, 255.0) as u8)
        }
        ReactivePalette::Neon => hsv_rgb(0.50 + c * 0.38, 0.88 - 0.12 * loud, 0.50 + 0.50 * loud),
        ReactivePalette::Accent => {
            let (h, s, v) = rgb_to_hsv(base);
            let shifted = hsv_rgb(h + (c - 0.4) * 0.25, (s * 0.9 + 0.1).clamp(0.0, 1.0), (v * 0.6 + 0.4 * loud).clamp(0.35, 1.0));
            pulse_rgb(shifted, loud, 0.45)
        }
    }
}

/// A smoothed log-spaced spectrum at time `t` (0..1 through the sound), in dB, read from the nearest
/// spectrogram column. Empty when there are no columns. Powers are averaged, like the mean spectrum.
pub fn live_curve(spectrogram: &[u8], cols: usize, rate: u32, t: f32) -> Vec<f32> {
    if cols == 0 || rate == 0 || spectrogram.len() < cols * SPEC_BINS {
        return Vec::new();
    }
    let c = ((t.clamp(0.0, 1.0) * cols as f32) as usize).min(cols - 1);
    let col = &spectrogram[c * SPEC_BINS..(c + 1) * SPEC_BINS];
    let power = |v: u8| 10f64.powf((v as f64 / 255.0 * -FLOOR_DB as f64 + FLOOR_DB as f64) / 10.0);
    let bin_hz = rate as f32 / FFT as f32;
    let (lo, hi) = (20f32.ln(), (rate as f32 / 2.0).max(40.0).ln());
    let mut bands: Vec<f32> = (0..LIVE_BANDS)
        .map(|b| {
            let f0 = (lo + (hi - lo) * b as f32 / LIVE_BANDS as f32).exp();
            let f1 = (lo + (hi - lo) * (b + 1) as f32 / LIVE_BANDS as f32).exp();
            let (b0, b1) = (f0 / bin_hz, f1 / bin_hz);
            let p = if b1 - b0 < 1.0 {
                // narrower than one FFT bin: interpolate between the neighbouring bins instead of repeating one
                let mid = (0.5 * (b0 + b1)).min((SPEC_BINS - 1) as f32);
                let (m, fr) = (mid as usize, mid.fract() as f64);
                power(col[m]) * (1.0 - fr) + power(col[(m + 1).min(SPEC_BINS - 1)]) * fr
            } else {
                let (k0, k1) = ((b0 as usize).min(SPEC_BINS - 1), (b1.ceil() as usize).min(SPEC_BINS));
                col[k0..k1.max(k0 + 1)].iter().map(|&v| power(v)).sum::<f64>() / (k1.max(k0 + 1) - k0) as f64
            };
            db(p.sqrt() as f32).max(FLOOR_DB)
        })
        .collect();
    // one 3-tap pass so the curve reads like an analyser, not raw bins
    let s = bands.clone();
    for b in 0..LIVE_BANDS {
        bands[b] = (s[b.saturating_sub(1)] + 2.0 * s[b] + s[(b + 1).min(LIVE_BANDS - 1)]) * 0.25;
    }
    bands
}

/// Analyses interleaved 16-bit samples (`channels` per frame). `None` when there are no samples.
pub fn analyse(pcm: &[i16], channels: usize, rate: u32) -> Option<View> {
    let ch = channels.max(1);
    let frames = pcm.len() / ch;
    if frames == 0 || rate == 0 {
        return None;
    }
    let mono: Vec<f32> = pcm.chunks_exact(ch).map(|f| f.iter().map(|&s| s as f32).sum::<f32>() / ch as f32 / 32768.0).collect();

    // waveform: the loudest sample of each slice over all channels, plus per-channel peaks & RMS body
    let slices = 600usize.min(frames);
    let mut peaks = Vec::with_capacity(slices);
    let mut peaks_l = Vec::with_capacity(slices);
    let mut peaks_r = Vec::with_capacity(slices);
    let mut rms_slices = Vec::with_capacity(slices);
    for b in 0..slices {
        let (a, z) = (b * frames / slices, ((b + 1) * frames / slices).max(b * frames / slices + 1).min(frames));
        let (mut p_all, mut p_l, mut p_r) = (0i32, 0i32, 0i32);
        let mut sq_sum = 0.0f64;
        for f in a..z {
            let base = f * ch;
            let s0 = (pcm[base] as i32).abs();
            p_l = p_l.max(s0);
            p_all = p_all.max(s0);
            if ch >= 2 {
                let s1 = (pcm[base + 1] as i32).abs();
                p_r = p_r.max(s1);
                p_all = p_all.max(s1);
                for c in 2..ch {
                    p_all = p_all.max((pcm[base + c] as i32).abs());
                }
            } else {
                p_r = p_l;
            }
            let m = mono[f] as f64;
            sq_sum += m * m;
        }
        peaks.push(p_all as f32 / 32768.0);
        peaks_l.push(p_l as f32 / 32768.0);
        peaks_r.push(p_r as f32 / 32768.0);
        rms_slices.push((sq_sum / (z - a).max(1) as f64).sqrt() as f32);
    }

    // loudness
    let peak = mono.iter().fold(0f32, |m, &x| m.max(x.abs()));
    let rms = (mono.iter().map(|&x| x as f64 * x as f64).sum::<f64>() / frames as f64).sqrt() as f32;
    let crossings = mono.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
    let env_slices = 300usize.min(frames);
    let env: Vec<f32> = (0..env_slices)
        .map(|b| {
            let (a, z) = (b * frames / env_slices, ((b + 1) * frames / env_slices).max(b * frames / env_slices + 1).min(frames));
            let s = &mono[a..z];
            (s.iter().map(|&x| x * x).sum::<f32>() / s.len() as f32).sqrt()
        })
        .collect();
    let envelope_db: Vec<f32> = env.iter().map(|&e| db(e).max(FLOOR_DB)).collect();

    // times: the first and last sample above -60 dB, and when the envelope first reaches 90% of its maximum
    let gate = 10f32.powf(-60.0 / 20.0);
    let first = mono.iter().position(|x| x.abs() > gate);
    let last = mono.iter().rposition(|x| x.abs() > gate);
    let seconds = frames as f32 / rate as f32;
    let (head_s, tail_s) = match (first, last) {
        (Some(f), Some(l)) => (f as f32 / rate as f32, (frames - 1 - l) as f32 / rate as f32),
        _ => (seconds, 0.0),
    };
    let env_max = env.iter().fold(0f32, |m, &e| m.max(e));
    let attack_slice = env.iter().position(|&e| e >= 0.9 * env_max).unwrap_or(0);
    let first_slice = first.map_or(0, |f| f * env_slices / frames);
    let attack_s = attack_slice.saturating_sub(first_slice) as f32 * seconds / env_slices as f32;

    // spectrogram and the average spectrum
    let cols = 700usize.min(frames.div_ceil(256).max(1));
    let window: Vec<f32> = (0..FFT).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / FFT as f32).cos()).collect();
    let mut spectrogram = vec![0u8; cols * SPEC_BINS];
    let mut mean_power = vec![0f64; SPEC_BINS];
    let (mut re, mut im) = (vec![0f32; FFT], vec![0f32; FFT]);
    for c in 0..cols {
        let centre = (c * frames + frames / 2) / cols;
        let start = centre as isize - (FFT / 2) as isize;
        for i in 0..FFT {
            let p = start + i as isize;
            re[i] = if p >= 0 && (p as usize) < frames { mono[p as usize] * window[i] } else { 0.0 };
            im[i] = 0.0;
        }
        fft(&mut re, &mut im);
        for k in 0..SPEC_BINS {
            // a full-scale sine reads about 0 dB: its peak bin holds amplitude * N / 4 with a Hann window
            let mag = (re[k] * re[k] + im[k] * im[k]).sqrt() / (FFT as f32 / 4.0);
            mean_power[k] += (mag * mag) as f64;
            let d = db(mag).clamp(FLOOR_DB, 0.0);
            spectrogram[c * SPEC_BINS + k] = ((d - FLOOR_DB) / -FLOOR_DB * 255.0).round() as u8;
        }
    }
    for p in &mut mean_power {
        *p /= cols as f64;
    }
    let bin_hz = rate as f32 / FFT as f32;
    let total: f64 = mean_power.iter().sum();
    let centroid_hz = if total > 0.0 { (mean_power.iter().enumerate().map(|(k, p)| k as f64 * bin_hz as f64 * p).sum::<f64>() / total) as f32 } else { 0.0 };
    let nyquist = rate as f32 / 2.0;
    let (lo, hi) = (20f32.ln(), nyquist.max(40.0).ln());
    let spectrum_db: Vec<f32> = (0..SPECTRUM_BARS)
        .map(|b| {
            let f0 = (lo + (hi - lo) * b as f32 / SPECTRUM_BARS as f32).exp();
            let f1 = (lo + (hi - lo) * (b + 1) as f32 / SPECTRUM_BARS as f32).exp();
            let (b0, b1) = (f0 / bin_hz, f1 / bin_hz);
            let p = if b1 - b0 < 1.0 {
                // narrower than one FFT bin: interpolate between the neighbouring bins instead of repeating one
                let mid = (0.5 * (b0 + b1)).min((SPEC_BINS - 1) as f32);
                let (i, t) = (mid as usize, mid.fract() as f64);
                mean_power[i] * (1.0 - t) + mean_power[(i + 1).min(SPEC_BINS - 1)] * t
            } else {
                let (k0, k1) = ((b0 as usize).min(SPEC_BINS - 1), (b1.ceil() as usize).min(SPEC_BINS));
                mean_power[k0..k1.max(k0 + 1)].iter().sum::<f64>() / (k1.max(k0 + 1) - k0) as f64
            };
            db(p.sqrt() as f32).max(FLOOR_DB)
        })
        .collect();

    Some(View {
        stats: Stats {
            frames,
            seconds,
            peak_db: db(peak),
            rms_db: db(rms),
            centroid_hz,
            crossings,
            silent: peak < 10f32.powf(-80.0 / 20.0),
            attack_s,
            head_s,
            tail_s,
        },
        peaks,
        peaks_l,
        peaks_r,
        rms_slices,
        envelope_db,
        spectrum_db,
        spectrogram,
        spec_cols: cols,
        rate,
    })
}

/// Applies a Pro-Q style perceptual tilt (in dB/octave, pivoted at 1 kHz) to a dB level at `hz`.
pub fn apply_tilt_db(db_val: f32, hz: f32, tilt_db_per_oct: f32) -> f32 {
    if tilt_db_per_oct.abs() <= 1e-4 || hz <= 0.0 || !db_val.is_finite() {
        return db_val;
    }
    let oct = (hz / 1000.0).log2();
    (db_val + oct * tilt_db_per_oct).clamp(FLOOR_DB, 0.0)
}

/// Nearest musical note name (12-TET, A4 = 440 Hz) for a frequency in Hz, e.g. `"A4"`, `"C#3"`.
pub fn freq_to_note(hz: f32) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    if !hz.is_finite() || hz < 15.0 || hz > 25000.0 {
        return String::new();
    }
    let midi = (69.0 + 12.0 * (hz / 440.0).log2()).round() as i32;
    let note = midi.rem_euclid(12) as usize;
    let octave = midi.div_euclid(12) - 1;
    format!("{}{}", NAMES[note], octave)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f32, rate: u32, seconds: f32, amp: f32) -> Vec<i16> {
        (0..(rate as f32 * seconds) as usize).map(|i| ((2.0 * std::f32::consts::PI * hz * i as f32 / rate as f32).sin() * amp * 32767.0) as i16).collect()
    }

    #[test]
    fn a_sine_has_the_expected_level_pitch_and_crossings() {
        let v = analyse(&sine(1000.0, 44100, 1.0, 0.5), 1, 44100).unwrap();
        assert!((v.stats.peak_db + 6.02).abs() < 0.1, "{}", v.stats.peak_db);
        assert!((v.stats.rms_db + 9.03).abs() < 0.2, "{}", v.stats.rms_db);
        assert!((v.stats.centroid_hz - 1000.0).abs() < 60.0, "{}", v.stats.centroid_hz);
        assert!((v.stats.crossings as i32 - 2000).abs() <= 3, "{}", v.stats.crossings);
        assert!(!v.stats.silent);
        // the loudest bar of the spectrum sits near 1 kHz
        let top = v.spectrum_db.iter().enumerate().max_by(|a, b| a.1.partial_cmp(b.1).unwrap()).unwrap().0;
        let f = (20f32.ln() + (22050f32.ln() - 20f32.ln()) * (top as f32 + 0.5) / SPECTRUM_BARS as f32).exp();
        assert!((f - 1000.0).abs() < 150.0, "{f}");
        // and the spectrogram's hottest row is the 1 kHz bin (1000 / 43.07 = 23)
        let col = &v.spectrogram[(v.spec_cols / 2) * SPEC_BINS..(v.spec_cols / 2 + 1) * SPEC_BINS];
        let hot = col.iter().enumerate().max_by_key(|(_, x)| **x).unwrap().0;
        assert!((hot as i32 - 23).abs() <= 1, "{hot}");
    }

    #[test]
    fn silence_and_gaps_are_measured() {
        let mut pcm = vec![0i16; 4410];
        pcm.extend(sine(440.0, 44100, 0.5, 0.8));
        pcm.extend(vec![0i16; 8820]);
        let v = analyse(&pcm, 1, 44100).unwrap();
        assert!((v.stats.head_s - 0.1).abs() < 0.01, "{}", v.stats.head_s);
        assert!((v.stats.tail_s - 0.2).abs() < 0.01, "{}", v.stats.tail_s);
        let quiet = analyse(&vec![0i16; 1000], 1, 44100).unwrap();
        assert!(quiet.stats.silent && quiet.stats.peak_db == f32::NEG_INFINITY);
        assert!(analyse(&[], 1, 44100).is_none());
    }

    #[test]
    fn stereo_is_mixed_and_the_waveform_keeps_the_loudest_channel() {
        let l = sine(500.0, 22050, 0.2, 0.9);
        let pcm: Vec<i16> = l.iter().flat_map(|&x| [x, 0]).collect();
        let v = analyse(&pcm, 2, 22050).unwrap();
        assert!(v.peaks.iter().cloned().fold(0.0, f32::max) > 0.85);
        assert_eq!(v.peaks.len(), 600.min(l.len()));
    }

    #[test]
    fn the_heat_ramp_runs_dark_to_bright() {
        let (a, b) = (heat(0), heat(255));
        assert!(a.iter().map(|&x| x as u32).sum::<u32>() < 60 && b.iter().map(|&x| x as u32).sum::<u32>() > 700);
    }

    #[test]
    fn pulse_follows_the_loud_slice() {
        assert_eq!(pulse_k(&[], 0.5), 0.0);
        let peaks = vec![0.0, 0.0, 1.0, 0.0];
        assert!((pulse_k(&peaks, 0.6) - 1.0).abs() < 1e-6);
        assert!((pulse_k(&peaks, 0.1) - 0.0).abs() < 1e-6);
        assert!((pulse_k(&peaks, 2.0) - 0.0).abs() < 1e-6);
    }

    #[test]
    fn pulse_leaves_the_accent_alone_when_quiet() {
        let base = [90u8, 170, 255];
        assert_eq!(pulse_rgb(base, 0.0, 0.65), base);
        assert_eq!(pulse_rgb(base, 1.0, 0.0), base);
        let hot = pulse_rgb(base, 1.0, 1.0);
        assert!(hot.iter().map(|&x| x as u32).sum::<u32>() > base.iter().map(|&x| x as u32).sum::<u32>());
        assert_eq!(hot, [255, 244, 230]);
    }

    #[test]
    fn live_curve_reads_the_playhead_column() {
        // two columns: silence, then full-scale
        let mut spec = vec![0u8; 2 * SPEC_BINS];
        for v in spec[SPEC_BINS..].iter_mut() {
            *v = 255;
        }
        let quiet = live_curve(&spec, 2, 44100, 0.1);
        let loud = live_curve(&spec, 2, 44100, 0.9);
        assert_eq!((quiet.len(), loud.len()), (LIVE_BANDS, LIVE_BANDS));
        assert!(quiet.iter().all(|&d| d <= FLOOR_DB + 1.0), "{:?}", &quiet[..4]);
        assert!(loud.iter().all(|&d| d > -1.0), "{:?}", &loud[..4]);
        assert!(live_curve(&[], 0, 44100, 0.5).is_empty());
        assert!(live_curve(&spec[..SPEC_BINS], 2, 44100, 0.5).is_empty());
    }

    #[test]
    fn live_centroid_and_reactive_track_frequency_and_loudness() {
        let mut spec = vec![0u8; 2 * SPEC_BINS];
        // column 0: low bin (~215 Hz); column 1: high bin (~6900 Hz)
        spec[5] = 220;
        spec[SPEC_BINS + 160] = 220;
        let lo = live_centroid_hz(&spec, 2, 44100, 0.1);
        let hi = live_centroid_hz(&spec, 2, 44100, 0.9);
        assert!(lo > 100.0 && lo < 400.0, "{lo}");
        assert!(hi > 5000.0 && hi < 9000.0, "{hi}");
        let base = [90u8, 170, 255];
        for p in [
            crate::settings::ReactivePalette::Spectrum,
            crate::settings::ReactivePalette::Thermal,
            crate::settings::ReactivePalette::Neon,
            crate::settings::ReactivePalette::Accent,
        ] {
            let a = reactive_rgb(p, base, 0.2, lo, 22050.0);
            let b = reactive_rgb(p, base, 0.95, hi, 22050.0);
            assert_ne!(a, b);
        }
        let r = resample_db(&[-60.0, -30.0, 0.0], 5);
        assert_eq!(r.len(), 5);
        assert!((r[2] + 30.0).abs() < 1e-4);
    }

    #[test]
    fn tilt_and_musical_notes_are_accurate() {
        assert_eq!(freq_to_note(440.0), "A4");
        assert_eq!(freq_to_note(261.63), "C4");
        assert_eq!(freq_to_note(880.0), "A5");
        assert!((apply_tilt_db(-20.0, 1000.0, 3.0) + 20.0).abs() < 1e-4);
        assert!((apply_tilt_db(-20.0, 2000.0, 3.0) + 17.0).abs() < 1e-4);
        assert!((apply_tilt_db(-20.0, 500.0, 3.0) + 23.0).abs() < 1e-4);
    }
}
