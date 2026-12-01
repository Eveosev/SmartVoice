//! In-process Silero VAD v5 (ONNX) detector with hysteresis and EnergyGate fallback.
//!
//! Operates on 16 kHz mono PCM in 512-sample (32 ms) frames as required by
//! Silero VAD v5. Incoming 20 ms [`AudioFrame`]s are buffered internally and
//! evaluated without blocking audio capture for network or external processes.

use voice_activity_detector::VoiceActivityDetector;

use crate::pcm::{AudioFrame, EnergyGate, VadEvent, VoiceDetector};
use crate::TARGET_SAMPLE_RATE_HZ;

/// Silero VAD v5 expects 512 samples per inference at 16 kHz (32 ms).
pub const SILERO_CHUNK_SAMPLES: usize = 512;
const SILERO_CHUNK_MS: u32 = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadEngineKind {
    /// Prefer in-process Silero ONNX; fall back to [`EnergyGate`] if unavailable.
    Auto,
    /// Require Silero ONNX when possible (still falls back to EnergyGate on init error).
    Silero,
    /// Legacy RMS + spectral flatness / ZCR energy gate.
    Energy,
}

impl VadEngineKind {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "silero" => Self::Silero,
            "energy" => Self::Energy,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Silero => "silero",
            Self::Energy => "energy",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VadConfig {
    pub engine: VadEngineKind,
    /// Silero speech probability threshold (`0.1..=0.95`).
    pub threshold: f32,
    pub margin_db: f32,
    pub min_speech_ms: u32,
    pub short_pause_ms: u32,
    pub long_pause_ms: u32,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            engine: VadEngineKind::Auto,
            threshold: 0.5,
            margin_db: 9.0,
            min_speech_ms: 280,
            short_pause_ms: 450,
            long_pause_ms: 1_200,
        }
    }
}

/// In-process Silero VAD v5 wrapper implementing [`VoiceDetector`].
pub struct SileroVadGate {
    vad: VoiceActivityDetector,
    threshold: f32,
    exit_threshold: f32,
    min_speech_ms: u32,
    short_pause_ms: u32,
    long_pause_ms: u32,
    pending: Vec<i16>,
    processed_samples: u64,
    in_speech: bool,
    speech_run_ms: u32,
    voiced_ms: u32,
    peak_run_ms: u32,
    silence_ms: u32,
    emitted_short: bool,
    emitted_long: bool,
    saw_speech: bool,
    last_prob: f32,
    last_level: f32,
}

impl SileroVadGate {
    pub fn new(
        threshold: f32,
        min_speech_ms: u32,
        short_pause_ms: u32,
        long_pause_ms: u32,
    ) -> Result<Self, String> {
        let vad = VoiceActivityDetector::builder()
            .sample_rate(TARGET_SAMPLE_RATE_HZ as i64)
            .chunk_size(SILERO_CHUNK_SAMPLES)
            .build()
            .map_err(|err| format!("silero vad init failed: {err}"))?;
        let threshold = threshold.clamp(0.1, 0.95);
        let exit_threshold = (threshold - 0.15).max(0.08);
        Ok(Self {
            vad,
            threshold,
            exit_threshold,
            min_speech_ms: min_speech_ms.max(SILERO_CHUNK_MS),
            short_pause_ms,
            long_pause_ms: long_pause_ms.max(short_pause_ms),
            pending: Vec::with_capacity(SILERO_CHUNK_SAMPLES * 2),
            processed_samples: 0,
            in_speech: false,
            speech_run_ms: 0,
            voiced_ms: 0,
            peak_run_ms: 0,
            silence_ms: 0,
            emitted_short: false,
            emitted_long: false,
            saw_speech: false,
            last_prob: 0.0,
            last_level: 0.0,
        })
    }

    pub fn last_probability(&self) -> f32 {
        self.last_prob
    }

    pub fn saw_speech(&self) -> bool {
        self.saw_speech
    }

    pub fn voiced_ms(&self) -> u32 {
        self.voiced_ms
    }

    pub fn peak_run_ms(&self) -> u32 {
        self.peak_run_ms
    }

    /// Flush any trailing samples (zero-padded to 512) at release so short
    /// utterances ending right before key-up are not clipped.
    pub fn reevaluate(&mut self) {
        if self.pending.len() >= SILERO_CHUNK_SAMPLES / 4 {
            let mut tail = Vec::with_capacity(SILERO_CHUNK_SAMPLES);
            tail.extend_from_slice(&self.pending);
            tail.resize(SILERO_CHUNK_SAMPLES, 0);
            self.pending.clear();
            let _ = self.step_chunk(&tail);
        }
    }

    fn step_chunk(&mut self, chunk: &[i16]) -> Option<VadEvent> {
        let prob = self.vad.predict(chunk.iter().copied());
        self.last_prob = prob;
        self.processed_samples = self.processed_samples.saturating_add(chunk.len() as u64);
        let t_ms = self.processed_samples * 1000 / TARGET_SAMPLE_RATE_HZ as u64;

        let active_threshold = if self.in_speech {
            self.exit_threshold
        } else {
            self.threshold
        };
        let is_speech = prob >= active_threshold;

        if is_speech {
            // A short pause closes the feeder's speech gate while Silero
            // keeps this utterance active until the long-pause threshold.
            let resumed = self.in_speech && self.emitted_short;
            self.silence_ms = 0;
            self.emitted_short = false;
            self.emitted_long = false;
            self.voiced_ms = self.voiced_ms.saturating_add(SILERO_CHUNK_MS);
            self.speech_run_ms = self.speech_run_ms.saturating_add(SILERO_CHUNK_MS);
            if self.speech_run_ms > self.peak_run_ms {
                self.peak_run_ms = self.speech_run_ms;
            }
            if resumed || (!self.in_speech && self.speech_run_ms >= self.min_speech_ms) {
                self.in_speech = true;
                self.saw_speech = true;
                return Some(VadEvent::SpeechStart { t_ms });
            }
            return None;
        }

        if !self.in_speech {
            self.speech_run_ms = 0;
            return None;
        }

        self.silence_ms = self.silence_ms.saturating_add(SILERO_CHUNK_MS);
        if !self.emitted_short && self.silence_ms >= self.short_pause_ms {
            self.emitted_short = true;
            return Some(VadEvent::SpeechEnd {
                t_ms,
                pause_ms: u64::from(self.silence_ms),
                long_pause: false,
            });
        }
        if !self.emitted_long && self.silence_ms >= self.long_pause_ms {
            self.emitted_long = true;
            self.in_speech = false;
            self.speech_run_ms = 0;
            return Some(VadEvent::SpeechEnd {
                t_ms,
                pause_ms: u64::from(self.silence_ms),
                long_pause: true,
            });
        }
        None
    }
}

impl VoiceDetector for SileroVadGate {
    fn push(&mut self, frame: &AudioFrame) -> Option<VadEvent> {
        self.last_level = rms_level(&frame.pcm);
        self.pending.extend_from_slice(&frame.pcm);
        let mut latest = None;
        while self.pending.len() >= SILERO_CHUNK_SAMPLES {
            let chunk: Vec<i16> = self.pending.drain(..SILERO_CHUNK_SAMPLES).collect();
            if let Some(ev) = self.step_chunk(&chunk) {
                latest = Some(ev);
            }
        }
        latest
    }

    fn level(&self) -> f32 {
        self.last_level
    }
}

/// Active VAD implementation inside a capture pipeline.
pub enum ActiveVad {
    Silero(SileroVadGate),
    Energy(EnergyGate),
}

impl ActiveVad {
    pub fn from_config(cfg: VadConfig) -> Self {
        match cfg.engine {
            VadEngineKind::Energy => Self::Energy(EnergyGate::new(
                cfg.margin_db,
                cfg.min_speech_ms,
                cfg.short_pause_ms,
                cfg.long_pause_ms,
            )),
            VadEngineKind::Auto | VadEngineKind::Silero => {
                match SileroVadGate::new(
                    cfg.threshold,
                    cfg.min_speech_ms,
                    cfg.short_pause_ms,
                    cfg.long_pause_ms,
                ) {
                    Ok(gate) => Self::Silero(gate),
                    Err(err) => {
                        eprintln!("smartvoice-audio: {err}; falling back to EnergyGate");
                        Self::Energy(EnergyGate::new(
                            cfg.margin_db,
                            cfg.min_speech_ms,
                            cfg.short_pause_ms,
                            cfg.long_pause_ms,
                        ))
                    }
                }
            }
        }
    }

    pub fn engine_name(&self) -> &'static str {
        match self {
            Self::Silero(_) => "silero",
            Self::Energy(_) => "energy",
        }
    }

    pub fn reevaluate(&mut self) {
        match self {
            Self::Silero(g) => g.reevaluate(),
            Self::Energy(g) => g.reevaluate(),
        }
    }

    pub fn saw_speech(&self) -> bool {
        match self {
            Self::Silero(g) => g.saw_speech(),
            Self::Energy(g) => g.saw_speech(),
        }
    }

    pub fn voiced_ms(&self) -> u32 {
        match self {
            Self::Silero(g) => g.voiced_ms(),
            Self::Energy(g) => g.voiced_ms(),
        }
    }

    pub fn peak_run_ms(&self) -> u32 {
        match self {
            Self::Silero(g) => g.peak_run_ms(),
            Self::Energy(g) => g.peak_run_ms(),
        }
    }

    pub fn noise_floor_db(&self) -> f32 {
        match self {
            Self::Silero(_) => -55.0,
            Self::Energy(g) => g.noise_floor_db(),
        }
    }
}

impl VoiceDetector for ActiveVad {
    fn push(&mut self, frame: &AudioFrame) -> Option<VadEvent> {
        match self {
            Self::Silero(g) => g.push(frame),
            Self::Energy(g) => g.push(frame),
        }
    }

    fn level(&self) -> f32 {
        match self {
            Self::Silero(g) => g.level(),
            Self::Energy(g) => g.level(),
        }
    }
}

fn rms_level(pcm: &[i16]) -> f32 {
    if pcm.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = pcm
        .iter()
        .map(|&s| {
            let v = s as f64 / 32768.0;
            v * v
        })
        .sum();
    let rms = (sum_sq / pcm.len() as f64).sqrt() as f32;
    if rms <= 1e-6 {
        return 0.0;
    }
    let db = 20.0 * rms.log10();
    ((db + 60.0) / 54.0).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{load_wav, FRAME_SAMPLES};
    use std::path::PathBuf;

    fn feed(gate: &mut SileroVadGate, pcm: &[i16]) -> Vec<VadEvent> {
        let mut events = Vec::new();
        for (idx, chunk) in pcm.chunks(FRAME_SAMPLES).enumerate() {
            let frame = AudioFrame {
                t0_ms: (idx as u64) * 20,
                pcm: chunk.to_vec(),
            };
            if let Some(ev) = gate.push(&frame) {
                events.push(ev);
            }
        }
        gate.reevaluate();
        events
    }

    #[test]
    fn silero_ignores_digital_silence_and_white_noise() {
        let mut gate = SileroVadGate::new(0.5, 160, 450, 1_200).expect("silero init");
        let silence = vec![0i16; 16_000];
        let events = feed(&mut gate, &silence);
        assert!(events.is_empty());
        assert!(!gate.saw_speech());

        let mut gate = SileroVadGate::new(0.5, 160, 450, 1_200).expect("silero init");
        // Deterministic pseudo-random white noise (mimics static/broadband noise).
        let mut seed: u32 = 0x1234_5678;
        let noise: Vec<i16> = (0..16_000)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                ((seed >> 16) as i16) / 6
            })
            .collect();
        let _ = feed(&mut gate, &noise);
        assert!(
            !gate.saw_speech(),
            "white noise must not trigger Silero VAD (voiced_ms={})",
            gate.voiced_ms()
        );
    }

    #[test]
    fn silero_detects_real_speech_in_fixture_wav() {
        let wav_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../eval/fixtures/hello_smartvoice.wav");
        let chunk = load_wav(&wav_path).expect("load hello_smartvoice.wav");
        let mut gate = SileroVadGate::new(0.45, 128, 450, 1_200).expect("silero init");
        let events = feed(&mut gate, &chunk.pcm);
        assert!(
            gate.saw_speech(),
            "Silero VAD should detect speech in hello_smartvoice.wav (voiced_ms={}, peak_run_ms={})",
            gate.voiced_ms(),
            gate.peak_run_ms()
        );
        assert!(
            events
                .iter()
                .any(|ev| matches!(ev, VadEvent::SpeechStart { .. })),
            "expected SpeechStart event, got {events:?}"
        );
    }

    #[test]
    fn silero_reopens_live_dictation_after_each_short_pause() {
        let wav = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../eval/fixtures/hello_smartvoice.wav");
        let clip = load_wav(&wav).unwrap();
        let speech = &clip.pcm[..28_000]; // skip the fixture's trailing silence
        let mut pcm = Vec::new();
        for gap_ms in [800, 800, 1_800, 1_800] {
            pcm.extend_from_slice(speech);
            pcm.resize(pcm.len() + 16 * gap_ms, 0);
        }
        let mut gate = SileroVadGate::new(0.5, 280, 450, 1_200).unwrap();
        let events = feed(&mut gate, &pcm);
        let sequence: Vec<_> = events
            .iter()
            .map(|event| match event {
                VadEvent::SpeechStart { .. } => "start",
                VadEvent::SpeechEnd {
                    long_pause: false, ..
                } => "short",
                VadEvent::SpeechEnd {
                    long_pause: true, ..
                } => "long",
            })
            .collect();
        assert_eq!(
            sequence,
            [
                "start", "short", "start", "short", "start", "short", "long", "start", "short",
                "long"
            ]
        );
    }

    #[test]
    fn active_vad_auto_selects_silero_and_energy_selects_energy() {
        let auto = ActiveVad::from_config(VadConfig::default());
        assert_eq!(auto.engine_name(), "silero");
        let energy = ActiveVad::from_config(VadConfig {
            engine: VadEngineKind::Energy,
            ..VadConfig::default()
        });
        assert_eq!(energy.engine_name(), "energy");
    }
}
