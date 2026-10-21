//! Microphone capture for SmartVoice.
//!
//! Target format: 16 kHz, mono, 16-bit PCM. cpal captures at the device rate
//! and we resample / downmix on stop.

mod pcm;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

pub use pcm::{
    AudioFrame, EnergyGate, IncrementalResampler, PcmRing, VadEvent, VoiceDetector, FRAME_SAMPLES,
};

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
struct StreamSlot(Option<cpal::Stream>);
unsafe impl Send for StreamSlot {}
unsafe impl Sync for StreamSlot {}

struct CapturePipe {
    resampler: IncrementalResampler,
    ring: PcmRing,
    gate: EnergyGate,
    pending: Vec<i16>,
    framed: usize,
    saw_speech: bool,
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
        Self {
            running: Arc::new(AtomicBool::new(false)),
            pipe: Arc::new(Mutex::new(idle_pipe(
                TARGET_SAMPLE_RATE_HZ,
                TARGET_CHANNELS,
            ))),
            level_bits: Arc::new(AtomicU32::new(0)),
            stream: StreamSlot(None),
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
        self.stop_stream();
        *self
            .pipe
            .lock()
            .map_err(|e| AudioError::Capture(e.to_string()))? =
            idle_pipe(TARGET_SAMPLE_RATE_HZ, TARGET_CHANNELS);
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
            .map_err(|e| AudioError::Capture(e.to_string()))? = idle_pipe(sample_rate, channels);

        let pipe = Arc::clone(&self.pipe);
        let running = Arc::clone(&self.running);
        let level_bits = Arc::clone(&self.level_bits);
        let err_fn = |err| eprintln!("smartvoice-audio: stream error: {err}");

        let stream = match config.sample_format() {
            cpal::SampleFormat::F32 => {
                let cfg: cpal::StreamConfig = config.clone().into();
                let pipe = Arc::clone(&pipe);
                let running = Arc::clone(&running);
                let level_bits = Arc::clone(&level_bits);
                device
                    .build_input_stream(
                        &cfg,
                        move |data: &[f32], _| {
                            push_f32(&running, &pipe, &level_bits, data);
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
                let level_bits = Arc::clone(&level_bits);
                device
                    .build_input_stream(
                        &cfg,
                        move |data: &[i16], _| {
                            let floats: Vec<f32> =
                                data.iter().map(|sample| *sample as f32 / 32768.0).collect();
                            push_f32(&running, &pipe, &level_bits, &floats);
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
                let level_bits = Arc::clone(&level_bits);
                device
                    .build_input_stream(
                        &cfg,
                        move |data: &[u16], _| {
                            let floats: Vec<f32> = data
                                .iter()
                                .map(|sample| (*sample as f32 / 32768.0) - 1.0)
                                .collect();
                            push_f32(&running, &pipe, &level_bits, &floats);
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
        self.stream = StreamSlot(Some(stream));
        Ok(())
    }

    pub fn stop(&mut self) -> Result<AudioChunk, AudioError> {
        Ok(self.stop_detailed()?.chunk)
    }

    pub fn stop_detailed(&mut self) -> Result<CaptureStop, AudioError> {
        self.running.store(false, Ordering::Relaxed);
        self.stop_stream();
        let mut pipe = self
            .pipe
            .lock()
            .map_err(|e| AudioError::Capture(e.to_string()))?;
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
        *pipe = idle_pipe(TARGET_SAMPLE_RATE_HZ, TARGET_CHANNELS);
        self.level_bits.store(0, Ordering::Relaxed);
        if stopped.truncated {
            eprintln!("smartvoice-audio: session PCM truncated at 300s");
        }
        Ok(stopped)
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    fn stop_stream(&mut self) {
        self.stream = StreamSlot(None);
    }
}

fn idle_pipe(from_hz: u32, channels: u16) -> CapturePipe {
    CapturePipe {
        resampler: IncrementalResampler::new(from_hz, channels),
        ring: PcmRing::new(300),
        gate: EnergyGate::default(),
        pending: Vec::new(),
        framed: 0,
        saw_speech: false,
    }
}

fn push_f32(
    running: &AtomicBool,
    pipe: &Mutex<CapturePipe>,
    level_bits: &AtomicU32,
    samples: &[f32],
) {
    if !running.load(Ordering::Relaxed) || samples.is_empty() {
        return;
    }
    let Ok(mut pipe) = pipe.lock() else {
        return;
    };
    let pcm = pipe.resampler.push(samples);
    if pcm.is_empty() {
        return;
    }
    pipe.ring.push(&pcm);
    pipe.pending.extend_from_slice(&pcm);
    while pipe.pending.len() >= FRAME_SAMPLES {
        let frame_pcm: Vec<i16> = pipe.pending.drain(..FRAME_SAMPLES).collect();
        let t0_ms = pipe.framed as u64 * 1000 / TARGET_SAMPLE_RATE_HZ as u64;
        pipe.framed += FRAME_SAMPLES;
        let frame = AudioFrame {
            t0_ms,
            pcm: frame_pcm,
        };
        if let Some(VadEvent::SpeechStart { .. }) = pipe.gate.push(&frame) {
            pipe.saw_speech = true;
        }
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
        push_f32(&running, &pipe, &level_bits, &silence);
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
        push_f32(&running, &pipe, &level_bits, &tone);
        let pipe = pipe.lock().unwrap();
        assert!(pipe.saw_speech);
        let level = f32::from_bits(level_bits.load(Ordering::Relaxed));
        assert!(level > 0.5, "level {level}");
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
