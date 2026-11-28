//! Microphone capture for SmartVoice.
//!
//! Target format: 16 kHz, mono, 16-bit PCM. cpal captures at the device rate
//! and we resample / downmix on stop.

mod chime;
mod pcm;
mod silero;
mod system_audio;

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

pub use chime::{play_chime_async, synthesize_chime, ChimeCue, SoundPreset};
pub use pcm::{
    AudioFrame, EnergyGate, IncrementalResampler, PcmRing, VadEvent, VoiceDetector, FRAME_SAMPLES,
};
pub use silero::{ActiveVad, SileroVadGate, VadConfig, VadEngineKind, SILERO_CHUNK_SAMPLES};
pub use system_audio::{OutputMuteControl, OutputMuteManager, PlatformOutputMute};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Samples per second expected by every ASR / omni backend.
pub const TARGET_SAMPLE_RATE_HZ: u32 = 16_000;

/// Single-channel capture.
pub const TARGET_CHANNELS: u16 = 1;

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("no input device")]
    NoInputDevice,
    #[error("unsupported format")]
    UnsupportedFormat,
    #[error("capture failed: {0}")]
    Capture(String),
    #[error("io: {0}")]
    Io(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioChunk {
    pub sample_rate_hz: u32,
    pub channels: u16,
    /// Little-endian signed 16-bit PCM.
    pub pcm: Vec<i16>,
}

impl AudioChunk {
    pub fn empty() -> Self {
        Self {
            sample_rate_hz: TARGET_SAMPLE_RATE_HZ,
            channels: TARGET_CHANNELS,
            pcm: Vec::new(),
        }
    }

    pub fn duration_ms(&self) -> u64 {
        if self.sample_rate_hz == 0 || self.channels == 0 {
            return 0;
        }
        let samples = self.pcm.len() as u64;
        samples * 1000 / (self.sample_rate_hz as u64 * self.channels as u64)
    }

    pub fn to_f32(&self) -> Vec<f32> {
        self.pcm.iter().map(|s| *s as f32 / 32768.0).collect()
    }
}

/// Linear resample + mono downmix → 16 kHz i16.
pub fn resample_to_16k_mono(samples: &[f32], from_hz: u32, channels: u16) -> Vec<i16> {
    if samples.is_empty() || from_hz == 0 || channels == 0 {
        return Vec::new();
    }
    let ch = channels as usize;
    let frames = samples.len() / ch;
    let mut mono = Vec::with_capacity(frames);
    for i in 0..frames {
        let mut acc = 0.0f32;
        for c in 0..ch {
            acc += samples[i * ch + c];
        }
        mono.push(acc / ch as f32);
    }
    if from_hz == TARGET_SAMPLE_RATE_HZ {
        return mono
            .into_iter()
            .map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
            .collect();
    }
    let ratio = TARGET_SAMPLE_RATE_HZ as f64 / from_hz as f64;
    let out_len = ((frames as f64) * ratio).round() as usize;
    let mut out = Vec::with_capacity(out_len);
    if mono.is_empty() {
        return out;
    }
    let last = mono.len() - 1;
    for i in 0..out_len {
        let src = i as f64 / ratio;
        let i0 = (src.floor() as usize).min(last);
        let i1 = (i0 + 1).min(last);
        let t = (src - i0 as f64) as f32;
        let s = mono[i0] * (1.0 - t) + mono[i1] * t;
        out.push((s.clamp(-1.0, 1.0) * 32767.0) as i16);
    }
    out
}

pub fn load_wav(path: &Path) -> Result<AudioChunk, AudioError> {
    let mut reader = hound::WavReader::open(path).map_err(|e| AudioError::Io(e.to_string()))?;
    let spec = reader.spec();
    let mut floats = Vec::new();
    match spec.sample_format {
        hound::SampleFormat::Int => match spec.bits_per_sample {
            16 => {
                for s in reader.samples::<i16>() {
                    let s = s.map_err(|e| AudioError::Io(e.to_string()))?;
                    floats.push(s as f32 / 32768.0);
                }
            }
            32 => {
                for s in reader.samples::<i32>() {
                    let s = s.map_err(|e| AudioError::Io(e.to_string()))?;
                    floats.push(s as f32 / 2147483648.0);
                }
            }
            8 => {
                for s in reader.samples::<i8>() {
                    let s = s.map_err(|e| AudioError::Io(e.to_string()))?;
                    floats.push(s as f32 / 128.0);
                }
            }
            _ => return Err(AudioError::UnsupportedFormat),
        },
        hound::SampleFormat::Float => {
            for s in reader.samples::<f32>() {
                let s = s.map_err(|e| AudioError::Io(e.to_string()))?;
                floats.push(s);
            }
        }
    }
    let pcm = resample_to_16k_mono(&floats, spec.sample_rate, spec.channels);
    Ok(AudioChunk {
        sample_rate_hz: TARGET_SAMPLE_RATE_HZ,
        channels: TARGET_CHANNELS,
        pcm,
    })
}

pub fn write_wav(path: &Path, chunk: &AudioChunk) -> Result<(), AudioError> {
    let spec = hound::WavSpec {
        channels: chunk.channels,
        sample_rate: chunk.sample_rate_hz,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).map_err(|e| AudioError::Io(e.to_string()))?;
    for s in &chunk.pcm {
        w.write_sample(*s)
            .map_err(|e| AudioError::Io(e.to_string()))?;
    }
    w.finalize().map_err(|e| AudioError::Io(e.to_string()))?;
    Ok(())
}

pub fn list_input_devices() -> Result<Vec<AudioDeviceInfo>, AudioError> {
    let host = cpal::default_host();
    let default_name = host.default_input_device().and_then(|d| d.name().ok());
    let mut out = Vec::new();
    let devices = host
        .input_devices()
        .map_err(|e| AudioError::Capture(e.to_string()))?;
    for device in devices {
        if let Ok(name) = device.name() {
            let is_default = default_name.as_deref() == Some(name.as_str());
            out.push(AudioDeviceInfo { name, is_default });
        }
    }
    Ok(out)
}

/// cpal::Stream is marked !Send because some backends are not; ALSA/WASAPI/coreaudio
/// streams are used from a single owner thread here.
#[allow(dead_code)]
struct StreamSlot(Option<cpal::Stream>, Arc<AtomicBool>);
unsafe impl Send for StreamSlot {}
unsafe impl Sync for StreamSlot {}

struct CapturePipe {
    resampler: IncrementalResampler,
    ring: PcmRing,
    gate: ActiveVad,
    pending: Vec<i16>,
    framed: usize,
    saw_speech: bool,
    events: VecDeque<VadEvent>,
    /// Samples already handed to [`CaptureView::poll_delta`].
    polled: usize,
}

/// One non-blocking read of audio that arrived since the previous poll.
#[derive(Debug, Clone)]
pub struct CaptureDelta {
    pub pcm: Vec<i16>,
    pub t0_ms: u64,
    pub events: Vec<VadEvent>,
    pub len_ms: u64,
    pub saw_speech: bool,
}

/// Shared view of a capture. The feeder thread uses this so it never holds the engine lock.
#[derive(Clone)]
pub struct CaptureView {
    running: Arc<AtomicBool>,
    pipe: Arc<Mutex<CapturePipe>>,
}

/// Voiced-speech totals for a take. Safe to read on release without stopping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpeechSnapshot {
    pub duration_ms: u64,
    pub saw_speech: bool,
    /// Frames that passed the VAD check, accumulated.
    pub voiced_ms: u32,
    /// Longest continuous voiced run. This, not `voiced_ms`, decides speech.
    pub peak_run_ms: u32,
    /// Session floor in dBFS, rounded. -55 for digital silence / Silero, never -100.
    pub noise_floor_db: i32,
    /// Active VAD engine name (`"silero"` or `"energy"`).
    pub vad_engine: &'static str,
}

/// What [`AudioCapture::stop_detailed`] returns. The chunk is already 16 kHz.
#[derive(Debug, Clone)]
pub struct CaptureStop {
    pub chunk: AudioChunk,
    pub duration_ms: u64,
    pub saw_speech: bool,
    pub truncated: bool,
}

/// cpal capture handle. Samples are resampled as they arrive.
pub struct AudioCapture {
    running: Arc<AtomicBool>,
    pipe: Arc<Mutex<CapturePipe>>,
    level_bits: Arc<AtomicU32>,
    stream: StreamSlot,
    cleanup: Arc<AtomicU32>,
    vad_config: VadConfig,
}

impl Default for AudioCapture {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for AudioCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioCapture")
            .field("running", &self.running.load(Ordering::Relaxed))
            .finish()
    }
}

impl AudioCapture {
    pub fn new() -> Self {
        let vad_config = VadConfig {
            engine: VadEngineKind::Energy,
            ..VadConfig::default()
        };
        Self {
            running: Arc::new(AtomicBool::new(false)),
            pipe: Arc::new(Mutex::new(idle_pipe_config(
                TARGET_SAMPLE_RATE_HZ,
                TARGET_CHANNELS,
                vad_config,
            ))),
            level_bits: Arc::new(AtomicU32::new(0)),
            stream: StreamSlot(None, Arc::new(AtomicBool::new(false))),
            cleanup: Arc::new(AtomicU32::new(0)),
            vad_config,
        }
    }

    /// Energy gate parameters used by the next `start_on`. Preserves the active engine kind.
    pub fn set_vad(&mut self, margin_db: f32, min_speech_ms: u32) {
        self.vad_config.margin_db = margin_db;
        self.vad_config.min_speech_ms = min_speech_ms.max(1);
        self.apply_vad_if_idle();
    }

    /// Full VAD configuration (Silero ONNX / Auto / Energy) used by the next `start_on`.
    pub fn set_vad_config(&mut self, mut cfg: VadConfig) {
        cfg.min_speech_ms = cfg.min_speech_ms.max(1);
        cfg.threshold = cfg.threshold.clamp(0.1, 0.95);
        self.vad_config = cfg;
        self.apply_vad_if_idle();
    }

    pub fn active_vad_engine(&self) -> &'static str {
        self.pipe
            .lock()
            .map(|p| p.gate.engine_name())
            .unwrap_or("energy")
    }

    fn apply_vad_if_idle(&mut self) {
        if self.is_running() {
            return;
        }
        if let Ok(mut pipe) = self.pipe.lock() {
            *pipe = idle_pipe_config(TARGET_SAMPLE_RATE_HZ, TARGET_CHANNELS, self.vad_config);
        }
    }

    pub fn view(&self) -> CaptureView {
        CaptureView {
            running: Arc::clone(&self.running),
            pipe: Arc::clone(&self.pipe),
        }
    }

    /// Push 16 kHz mono samples without opening a device. Tests use this to trip the gate.
    #[doc(hidden)]
    pub fn inject_16k_for_test(&self, pcm: &[i16]) {
        let Ok(mut pipe) = self.pipe.lock() else {
            return;
        };
        consume_pcm(&mut pipe, &self.level_bits, pcm);
    }

    #[doc(hidden)]
    pub fn set_running_for_test(&self, on: bool) {
        self.running.store(on, Ordering::Relaxed);
    }

    /// Voiced-speech decision for release. Does not stop the device.
    pub fn speech_snapshot(&self) -> SpeechSnapshot {
        let Ok(mut pipe) = self.pipe.lock() else {
            return SpeechSnapshot {
                duration_ms: 0,
                saw_speech: false,
                voiced_ms: 0,
                peak_run_ms: 0,
                noise_floor_db: -55,
                vad_engine: "energy",
            };
        };
        pipe.gate.reevaluate();
        pipe.saw_speech = pipe.gate.saw_speech();
        SpeechSnapshot {
            duration_ms: pipe.ring.len_ms(),
            saw_speech: pipe.gate.saw_speech(),
            voiced_ms: pipe.gate.voiced_ms(),
            peak_run_ms: pipe.gate.peak_run_ms(),
            noise_floor_db: pipe.gate.noise_floor_db().round() as i32,
            vad_engine: pipe.gate.engine_name(),
        }
    }

    /// Latest 30 Hz-friendly level in `0.0..=1.0`. Lock-free for the HUD thread.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level_bits.load(Ordering::Relaxed))
    }

    pub fn start(&mut self) -> Result<(), AudioError> {
        self.start_on(None)
    }

    pub fn start_on(&mut self, device_name: Option<&str>) -> Result<(), AudioError> {
        self.release_input();
        self.stop_stream();
        if !self.device_released() {
            return Err(AudioError::Capture(
                "麦克风仍在释放，请稍后再试；若持续无法恢复，请重启应用".into(),
            ));
        }
        *self
            .pipe
            .lock()
            .map_err(|e| AudioError::Capture(e.to_string()))? =
            self.fresh_pipe(TARGET_SAMPLE_RATE_HZ, TARGET_CHANNELS);
        self.level_bits.store(0, Ordering::Relaxed);

        let host = cpal::default_host();
        let device = match device_name {
            Some(want) => host
                .input_devices()
                .map_err(|e| AudioError::Capture(e.to_string()))?
                .find(|d| d.name().ok().as_deref() == Some(want)),
            None => host.default_input_device(),
        }
        .ok_or(AudioError::NoInputDevice)?;

        let config = device
            .default_input_config()
            .map_err(|e| AudioError::Capture(e.to_string()))?;
        let sample_rate = config.sample_rate().0;
        let channels = config.channels();
        *self
            .pipe
            .lock()
            .map_err(|e| AudioError::Capture(e.to_string()))? =
            self.fresh_pipe(sample_rate, channels);

        let pipe = Arc::clone(&self.pipe);
        let running = Arc::clone(&self.running);
        let active = Arc::new(AtomicBool::new(true));
        let level_bits = Arc::clone(&self.level_bits);
        let err_fn = |err| eprintln!("smartvoice-audio: stream error: {err}");

        let stream = match config.sample_format() {
            cpal::SampleFormat::F32 => {
                let cfg: cpal::StreamConfig = config.clone().into();
                let pipe = Arc::clone(&pipe);
                let running = Arc::clone(&running);
                let active = Arc::clone(&active);
                let level_bits = Arc::clone(&level_bits);
                device
                    .build_input_stream(
                        &cfg,
                        move |data: &[f32], _| {
                            push_f32(&running, &active, &pipe, &level_bits, data);
                        },
                        err_fn,
                        None,
                    )
                    .map_err(|e| AudioError::Capture(e.to_string()))?
            }
            cpal::SampleFormat::I16 => {
                let cfg: cpal::StreamConfig = config.clone().into();
                let pipe = Arc::clone(&pipe);
                let running = Arc::clone(&running);
                let active = Arc::clone(&active);
                let level_bits = Arc::clone(&level_bits);
                device
                    .build_input_stream(
                        &cfg,
                        move |data: &[i16], _| {
                            let floats: Vec<f32> =
                                data.iter().map(|sample| *sample as f32 / 32768.0).collect();
                            push_f32(&running, &active, &pipe, &level_bits, &floats);
                        },
                        err_fn,
                        None,
                    )
                    .map_err(|e| AudioError::Capture(e.to_string()))?
            }
            cpal::SampleFormat::U16 => {
                let cfg: cpal::StreamConfig = config.clone().into();
                let pipe = Arc::clone(&pipe);
                let running = Arc::clone(&running);
                let active = Arc::clone(&active);
                let level_bits = Arc::clone(&level_bits);
                device
                    .build_input_stream(
                        &cfg,
                        move |data: &[u16], _| {
                            let floats: Vec<f32> = data
                                .iter()
                                .map(|sample| (*sample as f32 / 32768.0) - 1.0)
                                .collect();
                            push_f32(&running, &active, &pipe, &level_bits, &floats);
                        },
                        err_fn,
                        None,
                    )
                    .map_err(|e| AudioError::Capture(e.to_string()))?
            }
            _ => return Err(AudioError::UnsupportedFormat),
        };

        stream
            .play()
            .map_err(|e| AudioError::Capture(e.to_string()))?;
        self.running.store(true, Ordering::Relaxed);
        self.stream = StreamSlot(Some(stream), active);
        Ok(())
    }

    /// Stop the capture callback from taking the pipe lock. Does not drop the
    /// cpal stream; that drop can wait on CoreAudio until the callback returns.
    pub fn release_input(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    pub fn stop(&mut self) -> Result<AudioChunk, AudioError> {
        Ok(self.stop_detailed()?.chunk)
    }

    pub fn stop_detailed(&mut self) -> Result<CaptureStop, AudioError> {
        self.release_input();
        self.stop_stream();
        let mut pipe = self
            .pipe
            .lock()
            .map_err(|e| AudioError::Capture(e.to_string()))?;
        pipe.gate.reevaluate();
        pipe.saw_speech = pipe.gate.saw_speech();
        let pcm = pipe.ring.all().to_vec();
        let stopped = CaptureStop {
            duration_ms: pipe.ring.len_ms(),
            saw_speech: pipe.saw_speech,
            truncated: pipe.ring.truncated(),
            chunk: AudioChunk {
                sample_rate_hz: TARGET_SAMPLE_RATE_HZ,
                channels: TARGET_CHANNELS,
                pcm,
            },
        };
        *pipe = self.fresh_pipe(TARGET_SAMPLE_RATE_HZ, TARGET_CHANNELS);
        self.level_bits.store(0, Ordering::Relaxed);
        if stopped.truncated {
            eprintln!("smartvoice-audio: session PCM truncated at 300s");
        }
        Ok(stopped)
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    pub fn device_released(&self) -> bool {
        self.cleanup.load(Ordering::SeqCst) == 0
    }

    fn stop_stream(&mut self) {
        let slot = std::mem::replace(
            &mut self.stream,
            StreamSlot(None, Arc::new(AtomicBool::new(false))),
        );
        slot.1.store(false, Ordering::SeqCst);
        if slot.0.is_none() {
            return;
        }
        let cleanup = Arc::clone(&self.cleanup);
        cleanup.fetch_add(1, Ordering::SeqCst);
        // Dropping a cpal stream waits until the input callback returns. On
        // macOS that wait can sit forever if the callback is blocked, and the
        // dictation thread is the one the overlay is waiting on. Detach the drop.
        let _ = std::thread::Builder::new()
            .name("smartvoice-audio-stop".into())
            .spawn(move || {
                drop(slot);
                cleanup.fetch_sub(1, Ordering::SeqCst);
            });
    }

    fn fresh_pipe(&self, from_hz: u32, channels: u16) -> CapturePipe {
        idle_pipe_config(from_hz, channels, self.vad_config)
    }
}

impl CaptureView {
    pub fn release_input(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    /// Copy new samples and drain VAD events. The lock is not held across decode.
    pub fn poll_delta(&self) -> CaptureDelta {
        let Ok(mut pipe) = self.pipe.lock() else {
            return CaptureDelta {
                pcm: Vec::new(),
                t0_ms: 0,
                events: Vec::new(),
                len_ms: 0,
                saw_speech: false,
            };
        };
        let len = pipe.ring.all().len();
        let start = pipe.polled.min(len);
        let pcm = pipe.ring.all()[start..].to_vec();
        let t0_ms = start as u64 * 1000 / TARGET_SAMPLE_RATE_HZ as u64;
        pipe.polled = len;
        let events = pipe.events.drain(..).collect();
        CaptureDelta {
            pcm,
            t0_ms,
            events,
            len_ms: pipe.ring.len_ms(),
            saw_speech: pipe.saw_speech,
        }
    }
}

#[allow(dead_code)]
fn idle_pipe(from_hz: u32, channels: u16) -> CapturePipe {
    idle_pipe_config(
        from_hz,
        channels,
        VadConfig {
            engine: VadEngineKind::Energy,
            ..VadConfig::default()
        },
    )
}

fn idle_pipe_config(from_hz: u32, channels: u16, cfg: VadConfig) -> CapturePipe {
    CapturePipe {
        resampler: IncrementalResampler::new(from_hz, channels),
        ring: PcmRing::new(300),
        gate: ActiveVad::from_config(cfg),
        pending: Vec::new(),
        framed: 0,
        saw_speech: false,
        events: VecDeque::new(),
        polled: 0,
    }
}

fn push_f32(
    running: &AtomicBool,
    active: &AtomicBool,
    pipe: &Mutex<CapturePipe>,
    level_bits: &AtomicU32,
    samples: &[f32],
) {
    if !running.load(Ordering::Relaxed) || !active.load(Ordering::SeqCst) || samples.is_empty() {
        return;
    }
    let Ok(mut pipe) = pipe.lock() else {
        return;
    };
    if !running.load(Ordering::SeqCst) || !active.load(Ordering::SeqCst) {
        return;
    }
    let pcm = pipe.resampler.push(samples);
    consume_pcm(&mut pipe, level_bits, &pcm);
}

fn consume_pcm(pipe: &mut CapturePipe, level_bits: &AtomicU32, pcm: &[i16]) {
    if pcm.is_empty() {
        return;
    }
    pipe.ring.push(pcm);
    pipe.pending.extend_from_slice(pcm);
    while pipe.pending.len() >= FRAME_SAMPLES {
        let frame_pcm: Vec<i16> = pipe.pending.drain(..FRAME_SAMPLES).collect();
        let t0_ms = pipe.framed as u64 * 1000 / TARGET_SAMPLE_RATE_HZ as u64;
        pipe.framed += FRAME_SAMPLES;
        let frame = AudioFrame {
            t0_ms,
            pcm: frame_pcm,
        };
        if let Some(event) = pipe.gate.push(&frame) {
            pipe.events.push_back(event);
        }
        pipe.saw_speech = pipe.gate.saw_speech();
        level_bits.store(pipe.gate.level().to_bits(), Ordering::Relaxed);
    }
}

/// Voice-activity helper stub (webrtc-vad / Silero later).
#[derive(Debug, Default)]
pub struct VoiceActivity;

impl VoiceActivity {
    pub fn is_speech(&self, _pcm: &[i16]) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_chunk_has_target_format() {
        let chunk = AudioChunk::empty();
        assert_eq!(chunk.sample_rate_hz, TARGET_SAMPLE_RATE_HZ);
        assert_eq!(chunk.channels, TARGET_CHANNELS);
        assert_eq!(chunk.duration_ms(), 0);
    }

    #[test]
    fn resample_48000_stereo_one_second() {
        let n = 48_000 * 2;
        let samples = vec![0.1f32; n];
        let pcm = resample_to_16k_mono(&samples, 48_000, 2);
        assert!((pcm.len() as i32 - 16_000).abs() <= 1);
        assert_eq!(
            AudioChunk {
                sample_rate_hz: TARGET_SAMPLE_RATE_HZ,
                channels: 1,
                pcm,
            }
            .duration_ms(),
            1000
        );
    }

    #[test]
    fn wav_roundtrip() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("smartvoice-audio-test-{}.wav", std::process::id()));
        let mut chunk = AudioChunk::empty();
        chunk.pcm = vec![0, 1000, -1000, 0];
        write_wav(&path, &chunk).unwrap();
        let loaded = load_wav(&path).unwrap();
        assert_eq!(loaded.sample_rate_hz, TARGET_SAMPLE_RATE_HZ);
        assert_eq!(loaded.pcm.len(), chunk.pcm.len());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn capture_pipe_emits_level_and_speech() {
        let running = AtomicBool::new(true);
        let pipe = Mutex::new(idle_pipe(16_000, 1));
        let level_bits = AtomicU32::new(0);
        let silence: Vec<f32> = vec![0.0; 16_000];
        push_f32(&running, &running, &pipe, &level_bits, &silence);
        let stopped = {
            let pipe = pipe.lock().unwrap();
            assert!(!pipe.saw_speech);
            pipe.ring.len_ms()
        };
        assert_eq!(stopped, 1_000);
        assert_eq!(f32::from_bits(level_bits.load(Ordering::Relaxed)), 0.0);

        let tone: Vec<f32> = (0..16_000)
            .map(|i| (i as f32 * 220.0 * std::f32::consts::TAU / 16_000.0).sin() * 0.3)
            .collect();
        push_f32(&running, &running, &pipe, &level_bits, &tone);
        let pipe = pipe.lock().unwrap();
        assert!(pipe.saw_speech);
        let level = f32::from_bits(level_bits.load(Ordering::Relaxed));
        assert!(level > 0.5, "level {level}");
    }

    #[test]
    fn inject_and_poll_delta_reports_speech() {
        let cap = AudioCapture::new();
        // 200 ms of silence locks the ambient floor. The tone then rises above it.
        let mut pcm = vec![0i16; 3_200];
        pcm.extend((0..12_800).map(|i| {
            let s = (i as f32 * 220.0 * std::f32::consts::TAU / 16_000.0).sin() * 0.3;
            (s.clamp(-1.0, 1.0) * 32767.0) as i16
        }));
        cap.inject_16k_for_test(&pcm);
        let view = cap.view();
        let delta = view.poll_delta();
        assert!(delta.saw_speech);
        assert!(delta
            .events
            .iter()
            .any(|event| matches!(event, VadEvent::SpeechStart { .. })));
        assert_eq!(delta.pcm.len(), 16_000);
        assert_eq!(delta.t0_ms, 0);
        assert_eq!(delta.len_ms, 1_000);
        let again = view.poll_delta();
        assert!(again.pcm.is_empty());
        assert!(again.events.is_empty());
    }

    #[test]
    fn start_without_mic_is_ok_or_no_device() {
        let mut cap = AudioCapture::new();
        match cap.start() {
            Ok(()) => {
                assert!(cap.is_running());
                let _ = cap.stop().unwrap();
                assert!(!cap.is_running());
            }
            Err(AudioError::NoInputDevice) | Err(AudioError::Capture(_)) => {}
            Err(other) => panic!("unexpected {other}"),
        }
    }
}
#[test]
fn retired_callback_does_not_write_into_a_new_capture() {
    let running = AtomicBool::new(true);
    let retired = AtomicBool::new(false);
    let pipe = Mutex::new(idle_pipe(16_000, 1));
    push_f32(&running, &retired, &pipe, &AtomicU32::new(0), &[0.3; 320]);
    assert_eq!(pipe.lock().unwrap().ring.len_ms(), 0);
}

#[test]
fn fragmented_sound_characterizes_cumulative_speech_gate() {
    let capture = AudioCapture::new();
    let mut pcm = vec![0; 3200];
    for _ in 0..4 {
        pcm.extend((0..1280).map(|i| {
            ((i as f32 * 220.0 * std::f32::consts::TAU / 16000.0).sin() * 10000.0) as i16
        }));
        pcm.extend(vec![0; 320]);
    }
    capture.inject_16k_for_test(&pcm);
    let snap = capture.speech_snapshot();
    assert_eq!(snap.voiced_ms, 320);
    assert_eq!(snap.peak_run_ms, 80);
    assert!(snap.saw_speech);
}
