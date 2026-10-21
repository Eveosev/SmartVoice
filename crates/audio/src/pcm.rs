//! Incremental 16 kHz PCM, a session buffer, and the energy-gate VAD.
//!
//! The capture callback feeds device-rate floats here. `stop` reads the ring
//! instead of resampling the whole take at the end.

use std::collections::VecDeque;

use super::TARGET_SAMPLE_RATE_HZ;

/// 20 ms at 16 kHz. The gate and level meter run on these frames.
pub const FRAME_SAMPLES: usize = 320;

/// One 16 kHz mono frame handed to a [`VoiceDetector`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioFrame {
    pub t0_ms: u64,
    pub pcm: Vec<i16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadEvent {
    SpeechStart {
        t_ms: u64,
    },
    SpeechEnd {
        t_ms: u64,
        pause_ms: u64,
        long_pause: bool,
    },
}

pub trait VoiceDetector: Send {
    fn push(&mut self, frame: &AudioFrame) -> Option<VadEvent>;
    /// Latest frame level in `0.0..=1.0`.
    fn level(&self) -> f32;
}

/// Session PCM at 16 kHz. Stops growing at `max_session_s` and sets [`truncated`](Self::truncated).
#[derive(Debug, Clone)]
pub struct PcmRing {
    samples: Vec<i16>,
    rate: u32,
    max_samples: usize,
    truncated: bool,
}

impl PcmRing {
    pub fn new(max_session_s: u64) -> Self {
        let max_samples = (max_session_s as usize).saturating_mul(TARGET_SAMPLE_RATE_HZ as usize);
        Self {
            samples: Vec::new(),
            rate: TARGET_SAMPLE_RATE_HZ,
            max_samples: max_samples.max(1),
            truncated: false,
        }
    }

    pub fn push(&mut self, pcm: &[i16]) {
        let room = self.max_samples.saturating_sub(self.samples.len());
        if pcm.len() > room {
            self.truncated = true;
            self.samples.extend_from_slice(&pcm[..room]);
        } else {
            self.samples.extend_from_slice(pcm);
        }
    }

    pub fn len_ms(&self) -> u64 {
        if self.rate == 0 {
            return 0;
        }
        self.samples.len() as u64 * 1000 / self.rate as u64
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }

    pub fn all(&self) -> &[i16] {
        &self.samples
    }

    pub fn slice_ms(&self, start_ms: u64, end_ms: u64) -> &[i16] {
        if end_ms <= start_ms || self.rate == 0 {
            return &[];
        }
        let start = self.index_at(start_ms).min(self.samples.len());
        let end = self.index_at(end_ms).min(self.samples.len());
        if end <= start {
            return &[];
        }
        &self.samples[start..end]
    }

    fn index_at(&self, ms: u64) -> usize {
        (ms as u128 * self.rate as u128 / 1000) as usize
    }
}

/// Stateful downmix + linear resample. Concatenated chunks match one-shot
/// [`super::resample_to_16k_mono`] on the same samples.
#[derive(Debug, Clone)]
pub struct IncrementalResampler {
    from_hz: u32,
    channels: u16,
    partial: Vec<f32>,
    mono: VecDeque<f32>,
    /// Absolute source-frame index of `mono[0]`.
    mono_origin: usize,
    input_frames: usize,
    emitted: usize,
}

impl IncrementalResampler {
    pub fn new(from_hz: u32, channels: u16) -> Self {
        Self {
            from_hz,
            channels,
            partial: Vec::new(),
            mono: VecDeque::new(),
            mono_origin: 0,
            input_frames: 0,
            emitted: 0,
        }
    }

    pub fn push(&mut self, interleaved: &[f32]) -> Vec<i16> {
        if self.from_hz == 0 || self.channels == 0 || interleaved.is_empty() {
            return Vec::new();
        }
        self.partial.extend_from_slice(interleaved);
        let ch = self.channels as usize;
        let frames = self.partial.len() / ch;
        if frames == 0 {
            return Vec::new();
        }
        for i in 0..frames {
            let mut acc = 0.0f32;
            for c in 0..ch {
                acc += self.partial[i * ch + c];
            }
            self.mono.push_back(acc / ch as f32);
        }
        let consumed = frames * ch;
        self.partial.drain(..consumed);
        self.input_frames += frames;
        self.emit()
    }

    fn emit(&mut self) -> Vec<i16> {
        let target = self.target_len();
        let mut out = Vec::new();
        while self.emitted < target {
            let sample = if self.from_hz == TARGET_SAMPLE_RATE_HZ {
                self.mono_at(self.emitted)
            } else {
                let ratio = TARGET_SAMPLE_RATE_HZ as f64 / self.from_hz as f64;
                let src = self.emitted as f64 / ratio;
                let last = self.input_frames - 1;
                let i0 = (src.floor() as usize).min(last);
                let i1 = (i0 + 1).min(last);
                let t = (src - i0 as f64) as f32;
                self.mono_at(i0) * (1.0 - t) + self.mono_at(i1) * t
            };
            out.push(sample_to_i16(sample));
            self.emitted += 1;
        }
        self.trim();
        out
    }

    fn target_len(&self) -> usize {
        if self.input_frames == 0 {
            return 0;
        }
        if self.from_hz == TARGET_SAMPLE_RATE_HZ {
            return self.input_frames;
        }
        let ratio = TARGET_SAMPLE_RATE_HZ as f64 / self.from_hz as f64;
        ((self.input_frames as f64) * ratio).round() as usize
    }

    fn mono_at(&self, index: usize) -> f32 {
        self.mono[index - self.mono_origin]
    }

    fn trim(&mut self) {
        let keep = if self.from_hz == TARGET_SAMPLE_RATE_HZ || self.from_hz == 0 {
            self.emitted
        } else {
            let ratio = TARGET_SAMPLE_RATE_HZ as f64 / self.from_hz as f64;
            (self.emitted as f64 / ratio).floor() as usize
        };
        let drop_n = keep.saturating_sub(self.mono_origin);
        if drop_n > 0 && drop_n <= self.mono.len() {
            self.mono.drain(..drop_n);
            self.mono_origin = keep;
        }
    }
}

fn sample_to_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * 32767.0) as i16
}

/// How long the opening of a take is treated as the room, not as speech.
const AMBIENT_WINDOW_MS: u32 = 200;
/// p90−p10 below this means the opening did not change level (hum, AGC noise,
/// digital silence, or a vowel that never rises). That level becomes the floor.
const STATIONARY_SPREAD_DB: f32 = 6.0;

#[derive(Debug, Clone, Copy)]
struct CalibSample {
    db: f32,
    speech_like: bool,
    frame_ms: u32,
}

/// RMS gate plus a voiced-speech check.
///
/// Energy alone treats a cough as speech: a cough is loud, but it is a short
/// broadband transient. A frame counts only when it is also tonal (low spectral
/// flatness) and its zero-crossing rate sits in the voiced range. `saw_speech`
/// becomes true once those frames accumulate to `min_speech_ms` (default 280).
///
/// The first 200 ms measures the room. A stationary opening (mains hum, AGC
/// noise, silence) locks the floor to that level, so the same sound cannot
/// clear the +9 dB margin. A level change inside the window keeps the quiet
/// end as the floor and counts the louder speech-like frames. A vowel that
/// starts at full level on the first sample is stationary and is not speech;
/// speech that rises after the opening still counts.
#[derive(Debug, Clone)]
pub struct EnergyGate {
    margin_db: f32,
    min_speech_ms: u32,
    short_pause_ms: u32,
    long_pause_ms: u32,
    noise_db: VecDeque<f32>,
    calib: Vec<CalibSample>,
    calib_ms: u32,
    /// Locked from the first 200 ms. `None` until that window closes.
    ambient_floor: Option<f32>,
    speech_run_ms: u32,
    /// Speech-like frames over the whole take. A pause does not reset this.
    voiced_ms: u32,
    silence_run_ms: u32,
    in_speech: bool,
    ever_speech: bool,
    ended_short: bool,
    ended_long: bool,
    level: f32,
    cursor_ms: u64,
}

impl Default for EnergyGate {
    fn default() -> Self {
        Self::new(9.0, 280, 450, 1_200)
    }
}

impl EnergyGate {
    pub fn new(
        margin_db: f32,
        min_speech_ms: u32,
        short_pause_ms: u32,
        long_pause_ms: u32,
    ) -> Self {
        Self {
            margin_db,
            min_speech_ms,
            short_pause_ms,
            long_pause_ms,
            noise_db: VecDeque::new(),
            calib: Vec::new(),
            calib_ms: 0,
            ambient_floor: None,
            speech_run_ms: 0,
            voiced_ms: 0,
            silence_run_ms: 0,
            in_speech: false,
            ever_speech: false,
            ended_short: false,
            ended_long: false,
            level: 0.0,
            cursor_ms: 0,
        }
    }

    pub fn saw_speech(&self) -> bool {
        self.ever_speech
    }

    /// Milliseconds of frames that passed the voiced-speech check.
    pub fn voiced_ms(&self) -> u32 {
        self.voiced_ms
    }

    /// Floor in dBFS. -55 until the first 200 ms have been measured.
    pub fn noise_floor_db(&self) -> f32 {
        self.noise_floor()
    }
}

impl VoiceDetector for EnergyGate {
    fn push(&mut self, frame: &AudioFrame) -> Option<VadEvent> {
        let frame_ms = frame_duration_ms(frame.pcm.len());
        if frame_ms == 0 {
            return None;
        }
        let db = rms_db(&frame.pcm);
        self.level = level_from_db(db);
        self.cursor_ms = self.cursor_ms.saturating_add(frame_ms as u64);
        if self.ambient_floor.is_none() {
            self.calib.push(CalibSample {
                db,
                speech_like: is_speech_like(&frame.pcm),
                frame_ms,
            });
            self.calib_ms = self.calib_ms.saturating_add(frame_ms);
            if self.calib_ms < AMBIENT_WINDOW_MS {
                return None;
            }
            return self.settle_ambient();
        }
        let floor = self.noise_floor();
        let energy = db > floor + self.margin_db;
        let voiced = energy && is_speech_like(&frame.pcm);
        if voiced {
            self.voiced_ms = self.voiced_ms.saturating_add(frame_ms);
            if self.voiced_ms >= self.min_speech_ms && !self.ever_speech {
                self.ever_speech = true;
                trace_gate(&format!("saw_speech voiced_ms={}", self.voiced_ms));
            }
            self.silence_run_ms = 0;
            self.ended_short = false;
            self.ended_long = false;
            self.speech_run_ms = self.speech_run_ms.saturating_add(frame_ms);
            if !self.in_speech && self.speech_run_ms >= self.min_speech_ms {
                self.in_speech = true;
                self.ever_speech = true;
                Some(VadEvent::SpeechStart {
                    t_ms: self.cursor_ms,
                })
            } else {
                None
            }
        } else {
            // A cough is loud but not speech. Keep it out of the noise floor
            // so the next vowel is still measured against the quiet room.
            if !energy {
                self.remember_noise(db);
            }
            self.speech_run_ms = 0;
            if self.in_speech || self.ended_short {
                self.silence_run_ms = self.silence_run_ms.saturating_add(frame_ms);
            }
            if self.in_speech && self.silence_run_ms >= self.short_pause_ms {
                self.in_speech = false;
                self.ended_short = true;
                Some(VadEvent::SpeechEnd {
                    t_ms: self.cursor_ms,
                    pause_ms: self.silence_run_ms as u64,
                    long_pause: false,
                })
            } else if self.ended_short
                && !self.ended_long
                && self.silence_run_ms >= self.long_pause_ms
            {
                self.ended_long = true;
                Some(VadEvent::SpeechEnd {
                    t_ms: self.cursor_ms,
                    pause_ms: self.silence_run_ms as u64,
                    long_pause: true,
                })
            } else {
                None
            }
        }
    }

    fn level(&self) -> f32 {
        self.level
    }
}

fn frame_duration_ms(samples: usize) -> u32 {
    (samples as u64 * 1000 / TARGET_SAMPLE_RATE_HZ as u64) as u32
}

fn rms_db(pcm: &[i16]) -> f32 {
    if pcm.is_empty() {
        return -100.0;
    }
    let mut sum = 0.0f64;
    for sample in pcm {
        let x = *sample as f64 / 32768.0;
        sum += x * x;
    }
    let rms = (sum / pcm.len() as f64).sqrt();
    if rms < 1e-8 {
        -100.0
    } else {
        (20.0 * rms.log10()) as f32
    }
}

fn level_from_db(db: f32) -> f32 {
    ((db + 60.0) / 60.0).clamp(0.0, 1.0)
}

/// Voiced speech is tonal and crosses zero a few times per pitch period.
/// A cough or breath blast is closer to noise: flat spectrum, or a crossing
/// rate no vowel produces.
fn is_speech_like(pcm: &[i16]) -> bool {
    if pcm.len() < 64 {
        return false;
    }
    let zcr = zero_crossing_rate(pcm);
    // 16 kHz: 70 Hz → ~0.009, 250 Hz → ~0.03, fricatives climb past ~0.15.
    if !(0.004..=0.16).contains(&zcr) {
        return false;
    }
    // A 64-tap rectangular DFT puts an 80–500 Hz sine at or below ~0.61 and
    // white noise at or above ~0.74. 0.68 is the gap between those two.
    spectral_flatness(pcm) < 0.68
}

fn zero_crossing_rate(pcm: &[i16]) -> f32 {
    if pcm.len() < 2 {
        return 0.0;
    }
    let mut crosses = 0u32;
    for pair in pcm.windows(2) {
        let left = pair[0];
        let right = pair[1];
        if (left < 0 && right >= 0) || (left >= 0 && right < 0) {
            crosses += 1;
        }
    }
    crosses as f32 / (pcm.len() - 1) as f32
}

/// Geometric mean of the magnitude spectrum over the arithmetic mean.
/// A sine is near 0. Broadband noise is near 1.
///
/// The frame is strided down to 64 taps. A full 320-point DFT on the capture
/// callback would be a few million trig calls per second of audio.
fn spectral_flatness(pcm: &[i16]) -> f32 {
    if pcm.len() < 8 {
        return 1.0;
    }
    let stride = (pcm.len() / 64).max(1);
    let n = pcm.len() / stride;
    if n < 8 {
        return 1.0;
    }
    let bins = n / 2;
    let mut log_sum = 0.0f64;
    let mut arith = 0.0f64;
    let count = (bins - 1) as f64;
    for k in 1..bins {
        let mut re = 0.0f64;
        let mut im = 0.0f64;
        let w = std::f64::consts::TAU * k as f64 / n as f64;
        for i in 0..n {
            let x = pcm[i * stride] as f64 / 32768.0;
            let angle = w * i as f64;
            re += x * angle.cos();
            im -= x * angle.sin();
        }
        let mag = (re * re + im * im).sqrt() + 1e-12;
        arith += mag;
        log_sum += mag.ln();
    }
    let geometric = (log_sum / count).exp();
    let mean = arith / count;
    if mean <= 1e-12 {
        return 1.0;
    }
    (geometric / mean) as f32
}

impl EnergyGate {
    fn settle_ambient(&mut self) -> Option<VadEvent> {
        let mut values: Vec<f32> = self.calib.iter().map(|sample| sample.db).collect();
        if values.is_empty() {
            self.ambient_floor = Some(-55.0);
            return None;
        }
        values.sort_by(|a, b| a.total_cmp(b));
        let last = values.len() - 1;
        let p10 = values[((values.len() as f32) * 0.10).floor() as usize];
        let p90_idx = (((values.len() as f32) * 0.90).ceil() as usize)
            .saturating_sub(1)
            .min(last);
        let p90 = values[p90_idx];
        let spread = p90 - p10;
        let stationary = spread < STATIONARY_SPREAD_DB;
        let floor = if stationary { p90 } else { p10 };
        self.ambient_floor = Some(floor);
        if !stationary {
            let mut run = 0u32;
            for sample in &self.calib {
                let energy = sample.db > floor + self.margin_db;
                if energy && sample.speech_like {
                    self.voiced_ms = self.voiced_ms.saturating_add(sample.frame_ms);
                    run = run.saturating_add(sample.frame_ms);
                } else {
                    run = 0;
                }
            }
            self.speech_run_ms = run;
            if self.voiced_ms >= self.min_speech_ms {
                self.ever_speech = true;
            }
            if run >= self.min_speech_ms {
                self.in_speech = true;
                self.ever_speech = true;
            }
        }
        self.calib.clear();
        trace_gate(&format!(
            "floor_db={floor:.1} spread_db={spread:.1} stationary={} voiced_ms={}",
            stationary as u8, self.voiced_ms
        ));
        if self.ever_speech {
            trace_gate(&format!("saw_speech voiced_ms={}", self.voiced_ms));
        }
        if self.in_speech {
            Some(VadEvent::SpeechStart {
                t_ms: self.cursor_ms,
            })
        } else {
            None
        }
    }

    fn noise_floor(&self) -> f32 {
        if let Some(floor) = self.ambient_floor {
            return floor;
        }
        if self.noise_db.len() < 10 {
            return -55.0;
        }
        let mut values: Vec<f32> = self.noise_db.iter().copied().collect();
        values.sort_by(|a, b| a.total_cmp(b));
        let idx = ((values.len() as f32) * 0.10).floor() as usize;
        values[idx.min(values.len() - 1)]
    }

    fn remember_noise(&mut self, db: f32) {
        if !db.is_finite() {
            return;
        }
        self.noise_db.push_back(db);
        while self.noise_db.len() > 50 {
            self.noise_db.pop_front();
        }
    }
}

fn trace_gate(msg: &str) {
    if !gate_log_enabled() {
        return;
    }
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    eprintln!("smartvoice: t={t} step=energy-gate {msg}");
}

fn gate_log_enabled() -> bool {
    if std::env::var("SMARTVOICE_STREAM_LOG").ok().as_deref() == Some("1") {
        return true;
    }
    std::env::var("RUST_LOG").ok().is_some_and(|raw| {
        raw.split(',').any(|part| {
            let level = part
                .rsplit_once('=')
                .map(|(_, level)| level)
                .unwrap_or(part)
                .trim();
            level.eq_ignore_ascii_case("debug") || level.eq_ignore_ascii_case("trace")
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resample_to_16k_mono;

    #[test]
    fn incremental_resample_matches_one_shot() {
        let mut samples = Vec::new();
        for i in 0..(48_000 * 2) {
            let t = i as f32 / (48_000.0 * 2.0);
            samples.push((t * 2.0 - 1.0) * 0.4);
        }
        let whole = resample_to_16k_mono(&samples, 48_000, 2);
        let mut inc = IncrementalResampler::new(48_000, 2);
        let mut got = Vec::new();
        for chunk in samples.chunks(137) {
            got.extend(inc.push(chunk));
        }
        assert_eq!(got, whole);
    }

    #[test]
    fn incremental_passthrough_16k_mono() {
        let samples: Vec<f32> = (0..1600).map(|i| (i as f32 / 2000.0).sin()).collect();
        let whole = resample_to_16k_mono(&samples, 16_000, 1);
        let mut inc = IncrementalResampler::new(16_000, 1);
        let mut got = Vec::new();
        for chunk in samples.chunks(100) {
            got.extend(inc.push(chunk));
        }
        assert_eq!(got, whole);
    }

    #[test]
    fn ring_slices_and_stops_at_cap() {
        let mut ring = PcmRing::new(1);
        ring.push(&[1, 2, 3, 4]);
        assert_eq!(ring.slice_ms(0, 1), &[1, 2, 3, 4]);
        let big = vec![7i16; TARGET_SAMPLE_RATE_HZ as usize + 10];
        ring.push(&big);
        assert!(ring.truncated());
        assert_eq!(ring.all().len(), TARGET_SAMPLE_RATE_HZ as usize);
        assert!(ring.slice_ms(5_000, 1).is_empty());
    }

    #[test]
    fn energy_gate_marks_sine_and_ignores_silence() {
        let mut gate = EnergyGate::default();
        let mut events = Vec::new();
        for frame in frames(&noise(16_000, 0.002, 7), 0) {
            if let Some(event) = gate.push(&frame) {
                events.push(event);
            }
        }
        assert!(events.is_empty(), "noise alone is not speech: {events:?}");

        let mut gate = EnergyGate::default();
        let mut pcm = noise(16_000 / 5, 0.002, 3);
        pcm.extend(sine(16_000, 0.3, 220.0));
        // 1.5 s of silence so the long-pause edge (1.2 s) can fire.
        pcm.extend(vec![0i16; 16_000 + 8_000]);
        let mut events = Vec::new();
        for frame in frames(&pcm, 0) {
            if let Some(event) = gate.push(&frame) {
                events.push(event);
            }
        }
        assert!(
            events
                .iter()
                .any(|event| matches!(event, VadEvent::SpeechStart { .. })),
            "{events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                VadEvent::SpeechEnd {
                    long_pause: false,
                    pause_ms,
                    ..
                } if *pause_ms >= 450 && *pause_ms < 1_200
            )),
            "{events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                VadEvent::SpeechEnd {
                    long_pause: true,
                    pause_ms,
                    ..
                } if *pause_ms >= 1_200
            )),
            "{events:?}"
        );
        assert!(gate.level() >= 0.0 && gate.level() <= 1.0);
        assert!(gate.saw_speech());
    }

    fn frames(pcm: &[i16], t0: u64) -> Vec<AudioFrame> {
        pcm.chunks(FRAME_SAMPLES)
            .enumerate()
            .map(|(i, chunk)| AudioFrame {
                t0_ms: t0 + i as u64 * 20,
                pcm: chunk.to_vec(),
            })
            .collect()
    }

    fn sine(n: usize, amp: f32, hz: f32) -> Vec<i16> {
        (0..n)
            .map(|i| {
                let s = (i as f32 * hz * std::f32::consts::TAU / 16_000.0).sin() * amp;
                sample_to_i16(s)
            })
            .collect()
    }

    fn noise(n: usize, amp: f32, seed: u32) -> Vec<i16> {
        let mut x = seed | 1;
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let unit = (x >> 8) as f32 / (1u32 << 24) as f32;
                sample_to_i16((unit * 2.0 - 1.0) * amp)
            })
            .collect()
    }

    #[test]
    fn cough_bursts_and_loud_noise_are_not_speech() {
        let mut gate = EnergyGate::default();
        let mut pcm = noise(8_000, 0.002, 1);
        pcm.extend(noise(1_920, 0.85, 9));
        pcm.extend(vec![0i16; 8_000]);
        pcm.extend(noise(1_920, 0.85, 11));
        pcm.extend(vec![0i16; 16_000 * 2]);
        for frame in frames(&pcm, 0) {
            let _ = gate.push(&frame);
        }
        assert!(
            !gate.saw_speech(),
            "two coughs counted as speech, voiced_ms={}",
            gate.voiced_ms()
        );
        assert!(gate.voiced_ms() < 280, "voiced_ms={}", gate.voiced_ms());

        let mut loud = EnergyGate::default();
        for frame in frames(&noise(16_000, 0.55, 4), 0) {
            let _ = loud.push(&frame);
        }
        assert!(
            !loud.saw_speech(),
            "1s of noise counted as speech, voiced_ms={}",
            loud.voiced_ms()
        );
    }

    #[test]
    fn voiced_frames_accumulate_across_a_gap() {
        let mut gate = EnergyGate::default();
        // The first 200 ms is the room. The tone has to rise above that floor.
        let mut lead = noise(3_200, 0.002, 5);
        lead.extend(sine(3_200, 0.35, 180.0));
        for frame in frames(&lead, 0) {
            let _ = gate.push(&frame);
        }
        assert!(
            !gate.saw_speech(),
            "200ms of tone is under 280ms, voiced_ms={}",
            gate.voiced_ms()
        );
        for frame in frames(&vec![0i16; 1_600], 0) {
            let _ = gate.push(&frame);
        }
        for frame in frames(&sine(2_080, 0.35, 180.0), 0) {
            let _ = gate.push(&frame);
        }
        assert!(
            gate.saw_speech(),
            "200ms + 130ms of tone should pass 280ms, voiced_ms={}",
            gate.voiced_ms()
        );
    }

    #[test]
    fn digital_silence_and_room_hum_stay_below_the_ambient_floor() {
        let mut silent = EnergyGate::default();
        for frame in frames(&vec![0i16; 16_000], 0) {
            let _ = silent.push(&frame);
        }
        assert!(!silent.saw_speech());
        assert_eq!(silent.voiced_ms(), 0);

        let mut hum = EnergyGate::default();
        for frame in frames(&room_hum(16_000), 0) {
            let _ = hum.push(&frame);
        }
        assert!(
            !hum.saw_speech(),
            "1s of room hum counted as speech, voiced_ms={} floor={}",
            hum.voiced_ms(),
            hum.noise_floor_db()
        );
        assert!(hum.voiced_ms() < 280, "voiced_ms={}", hum.voiced_ms());
    }

    #[test]
    fn stationary_tone_from_the_first_sample_is_the_room() {
        let mut gate = EnergyGate::default();
        for frame in frames(&sine(16_000, 0.35, 180.0), 0) {
            let _ = gate.push(&frame);
        }
        assert!(
            !gate.saw_speech(),
            "a flat tone from t=0 is the ambient floor, voiced_ms={}",
            gate.voiced_ms()
        );
    }

    fn room_hum(n: usize) -> Vec<i16> {
        let mut drift = 0.0f32;
        let mut x = 11u32 | 1;
        (0..n)
            .map(|i| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let unit = (x >> 8) as f32 / (1u32 << 24) as f32;
                drift = drift * 0.985 + (unit * 2.0 - 1.0) * 0.004;
                let t = i as f32 / 16_000.0;
                let hum = (t * 60.0 * std::f32::consts::TAU).sin() * 0.015
                    + (t * 120.0 * std::f32::consts::TAU).sin() * 0.008;
                sample_to_i16(hum + drift)
            })
            .collect()
    }
}
