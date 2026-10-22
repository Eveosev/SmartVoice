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

/// Opening of a take. Key-click and mic power-on live here and are not the room.
const SKIP_MS: u32 = 100;
/// Window used for the session noise percentile.
const FLOOR_WINDOW_MS: u32 = 400;
/// Need this many post-skip frames before a percentile is meaningful.
const FLOOR_MIN_FRAMES: usize = 8;
/// Digital silence. A floor of -100 makes every room tone look like speech.
const DIGITAL_DB: f32 = -90.0;
/// Used when the take is digital silence, or when a quiet prefix is the room.
const DEFAULT_FLOOR_DB: f32 = -55.0;
/// Contiguous digital silence after the skip. That quiet stretch is the room,
/// so a tone that starts afterwards is speech and must not raise the floor.
const QUIET_PREFIX_MS: u32 = 80;

#[derive(Debug, Clone, Copy)]
struct FrameMark {
    db: f32,
    speech_like: bool,
    frame_ms: u32,
    skipped: bool,
}

/// RMS gate plus a voiced-speech check.
///
/// Energy alone treats a cough as speech: a cough is loud, but it is a short
/// broadband transient. A frame counts only when it is also tonal (low spectral
/// flatness) and its zero-crossing rate sits in the voiced range. `saw_speech`
/// becomes true only when one continuous run of those frames reaches
/// `min_speech_ms` (default 280). A gap resets the run. Adding the pieces of a
/// cough together is not speech.
///
/// The floor is the low percentile of frame RMS over the take, skipping the
/// first 100 ms. Digital silence (-100 dBFS) is not a floor; the fallback is
/// -55. A stationary hum therefore sits on its own level and does not count.
/// A tone that starts after real silence still clears -55. [`EnergyGate::reevaluate`]
/// recounts the longest run against the settled floor so frames scored against
/// the temporary -55 default are dropped when they were the room all along.
#[derive(Debug, Clone)]
pub struct EnergyGate {
    margin_db: f32,
    min_speech_ms: u32,
    short_pause_ms: u32,
    long_pause_ms: u32,
    frames: Vec<FrameMark>,
    /// Settled session floor. `None` until the first post-skip frames exist.
    ambient_floor: Option<f32>,
    floor_traced: bool,
    speech_run_ms: u32,
    /// Longest continuous speech-like run. Logged as `run_ms`. A pause resets
    /// [`Self::speech_run_ms`]; the peak is kept for the release line only.
    peak_run_ms: u32,
    /// Speech-like frames over the whole take. A pause does not reset this.
    /// `saw_speech` is this total reaching `min_speech_ms`.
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
            frames: Vec::new(),
            ambient_floor: None,
            floor_traced: false,
            speech_run_ms: 0,
            peak_run_ms: 0,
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

    /// Longest continuous voiced run, in milliseconds.
    pub fn peak_run_ms(&self) -> u32 {
        self.peak_run_ms
    }

    /// Floor in dBFS. -55 until the session percentile has settled, and never -100.
    pub fn noise_floor_db(&self) -> f32 {
        self.noise_floor()
    }

    /// Recount voiced frames against the session floor. Call this at release:
    /// the live path may have scored the opening against the -55 default.
    pub fn reevaluate(&mut self) {
        let floor = settled_floor(&self.frames);
        self.ambient_floor = Some(floor);
        let mut voiced = 0u32;
        let mut run = 0u32;
        let mut peak = 0u32;
        for frame in &self.frames {
            if frame.skipped {
                continue;
            }
            if frame.db > floor + self.margin_db && frame.speech_like {
                voiced = voiced.saturating_add(frame.frame_ms);
                run = run.saturating_add(frame.frame_ms);
                if run > peak {
                    peak = run;
                }
            } else {
                run = 0;
            }
        }
        self.voiced_ms = voiced;
        self.speech_run_ms = run;
        self.peak_run_ms = peak;
        self.ever_speech = voiced >= self.min_speech_ms;
        self.in_speech = run >= self.min_speech_ms;
        trace_gate(&format!(
            "floor_db={floor:.1} voiced_ms={voiced} run_ms={peak} reevaluate=1"
        ));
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
        let skipped = self.cursor_ms < u64::from(SKIP_MS);
        self.cursor_ms = self.cursor_ms.saturating_add(frame_ms as u64);
        self.frames.push(FrameMark {
            db,
            speech_like: if skipped {
                false
            } else {
                is_speech_like(&frame.pcm)
            },
            frame_ms,
            skipped,
        });
        if skipped {
            return None;
        }
        self.refresh_floor();
        let floor = self.noise_floor();
        let energy = db > floor + self.margin_db;
        let speech_like = self.frames.last().is_some_and(|mark| mark.speech_like);
        let voiced = energy && speech_like;
        if voiced {
            self.voiced_ms = self.voiced_ms.saturating_add(frame_ms);
            self.silence_run_ms = 0;
            self.ended_short = false;
            self.ended_long = false;
            self.speech_run_ms = self.speech_run_ms.saturating_add(frame_ms);
            if self.speech_run_ms > self.peak_run_ms {
                self.peak_run_ms = self.speech_run_ms;
            }
            if !self.ever_speech && self.voiced_ms >= self.min_speech_ms {
                self.ever_speech = true;
                trace_gate(&format!(
                    "saw_speech run_ms={} voiced_ms={}",
                    self.peak_run_ms, self.voiced_ms
                ));
            }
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
    fn refresh_floor(&mut self) {
        let n = self.frames.len();
        if n > 120 && n % 8 != 0 {
            return;
        }
        let floor = settled_floor(&self.frames);
        let changed = self
            .ambient_floor
            .is_none_or(|prev| (prev - floor).abs() > 0.4);
        self.ambient_floor = Some(floor);
        if changed && !self.floor_traced && self.post_skip_frames() >= FLOOR_MIN_FRAMES {
            self.floor_traced = true;
            trace_gate(&format!("floor_db={floor:.1} voiced_ms={}", self.voiced_ms));
        }
    }

    fn post_skip_frames(&self) -> usize {
        self.frames.iter().filter(|frame| !frame.skipped).count()
    }

    fn noise_floor(&self) -> f32 {
        self.ambient_floor.unwrap_or(DEFAULT_FLOOR_DB)
    }
}

/// p20 of 400 ms windows over the post-skip frames. Windows that are only
/// digital silence are ignored. A long digital prefix means the room is at
/// least as quiet as [`DEFAULT_FLOOR_DB`], so later audio cannot raise it.
fn settled_floor(frames: &[FrameMark]) -> f32 {
    let post: Vec<&FrameMark> = frames.iter().filter(|frame| !frame.skipped).collect();
    if post.len() < FLOOR_MIN_FRAMES {
        return DEFAULT_FLOOR_DB;
    }
    let mut prefix_ms = 0u32;
    for frame in &post {
        if frame.db > DIGITAL_DB {
            break;
        }
        prefix_ms = prefix_ms.saturating_add(frame.frame_ms);
    }
    let mut best: Option<f32> = None;
    let mut start = 0usize;
    while start < post.len() {
        let mut ms = 0u32;
        let mut audible = Vec::new();
        let mut i = start;
        while i < post.len() && ms < FLOOR_WINDOW_MS {
            if post[i].db > DIGITAL_DB {
                audible.push(post[i].db);
            }
            ms = ms.saturating_add(post[i].frame_ms);
            i += 1;
        }
        if audible.len() >= 4 {
            let p = percentile(&audible, 0.20);
            if p > DIGITAL_DB {
                best = Some(best.map_or(p, |prev| prev.min(p)));
            }
        }
        if i == post.len() {
            break;
        }
        start += 5;
    }
    let Some(floor) = best else {
        return DEFAULT_FLOOR_DB;
    };
    if prefix_ms >= QUIET_PREFIX_MS {
        floor.min(DEFAULT_FLOOR_DB)
    } else {
        floor
    }
}

fn percentile(values: &[f32], p: f32) -> f32 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let idx = ((sorted.len() as f32) * p).floor() as usize;
    sorted[idx.min(sorted.len() - 1)]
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
            "200ms of tone is under 280ms, run_ms={}",
            gate.peak_run_ms()
        );
        for frame in frames(&vec![0i16; 1_600], 0) {
            let _ = gate.push(&frame);
        }
        for frame in frames(&sine(2_080, 0.35, 180.0), 0) {
            let _ = gate.push(&frame);
        }
        gate.reevaluate();
        assert!(
            gate.voiced_ms() >= 280,
            "the pieces still add up, voiced_ms={}",
            gate.voiced_ms()
        );
        assert!(
            gate.saw_speech(),
            "voiced totals open the final, voiced_ms={}",
            gate.voiced_ms()
        );
        assert!(gate.peak_run_ms() < 280, "run_ms={}", gate.peak_run_ms());
    }

    #[test]
    fn a_continuous_voiced_run_is_speech() {
        let mut gate = EnergyGate::default();
        let mut lead = noise(3_200, 0.002, 5);
        lead.extend(sine(6_400, 0.35, 180.0));
        for frame in frames(&lead, 0) {
            let _ = gate.push(&frame);
        }
        gate.reevaluate();
        assert!(
            gate.saw_speech(),
            "400ms of tone is one run, run_ms={}",
            gate.peak_run_ms()
        );
        assert!(gate.peak_run_ms() >= 280, "run_ms={}", gate.peak_run_ms());
    }

    #[test]
    fn a_short_tonal_burst_is_not_speech() {
        let mut gate = EnergyGate::default();
        let mut lead = noise(3_200, 0.002, 5);
        lead.extend(sine(2_560, 0.35, 180.0));
        for frame in frames(&lead, 0) {
            let _ = gate.push(&frame);
        }
        gate.reevaluate();
        assert!(
            !gate.saw_speech(),
            "160ms of tone is a cough-length burst, run_ms={} voiced_ms={}",
            gate.peak_run_ms(),
            gate.voiced_ms()
        );
        assert!(gate.peak_run_ms() < 280, "run_ms={}", gate.peak_run_ms());
    }

    #[test]
    fn digital_silence_and_room_hum_stay_below_the_ambient_floor() {
        let mut silent = EnergyGate::default();
        for frame in frames(&vec![0i16; 16_000], 0) {
            let _ = silent.push(&frame);
        }
        assert!(!silent.saw_speech());
        assert_eq!(silent.voiced_ms(), 0);
        silent.reevaluate();
        assert!(
            (silent.noise_floor_db() - DEFAULT_FLOOR_DB).abs() < 0.5,
            "digital silence must fall back to -55, floor={}",
            silent.noise_floor_db()
        );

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
        gate.reevaluate();
        assert!(
            !gate.saw_speech(),
            "a flat tone from t=0 is the ambient floor, voiced_ms={} floor={}",
            gate.voiced_ms(),
            gate.noise_floor_db()
        );
        assert!(
            gate.noise_floor_db() > -40.0,
            "the tone itself is the floor, got {}",
            gate.noise_floor_db()
        );
    }

    #[test]
    fn click_then_hum_does_not_lock_the_floor_at_digital_silence() {
        let mut pcm = vec![0i16; 1_280];
        pcm.extend(sine(640, 0.9, 180.0));
        pcm.extend(room_hum(1_400 * 16));
        let mut gate = EnergyGate::default();
        for frame in frames(&pcm, 0) {
            let _ = gate.push(&frame);
        }
        gate.reevaluate();
        assert!(
            !gate.saw_speech(),
            "click then hum counted as speech, voiced_ms={} floor={}",
            gate.voiced_ms(),
            gate.noise_floor_db()
        );
        assert!(gate.voiced_ms() < 280, "voiced_ms={}", gate.voiced_ms());
        let floor = gate.noise_floor_db();
        assert!(
            floor > -70.0 && floor < -15.0,
            "floor should be the hum, not -100: {floor}"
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
