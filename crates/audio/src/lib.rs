//! Microphone capture for SmartVoice.
//!
//! Target format: 16 kHz, mono, 16-bit PCM. cpal captures at the device rate
//! and we resample / downmix on stop.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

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

/// cpal capture handle. Samples accumulate until [`AudioCapture::stop`].
pub struct AudioCapture {
    running: Arc<AtomicBool>,
    buffer: Arc<Mutex<Vec<f32>>>,
    source_rate: Arc<Mutex<u32>>,
    source_channels: Arc<Mutex<u16>>,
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
            buffer: Arc::new(Mutex::new(Vec::new())),
            source_rate: Arc::new(Mutex::new(TARGET_SAMPLE_RATE_HZ)),
            source_channels: Arc::new(Mutex::new(TARGET_CHANNELS)),
            stream: StreamSlot(None),
        }
    }

    pub fn start(&mut self) -> Result<(), AudioError> {
        self.start_on(None)
    }

    pub fn start_on(&mut self, device_name: Option<&str>) -> Result<(), AudioError> {
        self.stop_stream();
        self.buffer
            .lock()
            .map_err(|e| AudioError::Capture(e.to_string()))?
            .clear();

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
            .source_rate
            .lock()
            .map_err(|e| AudioError::Capture(e.to_string()))? = sample_rate;
        *self
            .source_channels
            .lock()
            .map_err(|e| AudioError::Capture(e.to_string()))? = channels;

        let buffer = Arc::clone(&self.buffer);
        let running = Arc::clone(&self.running);
        let err_fn = |err| eprintln!("smartvoice-audio: stream error: {err}");

        let stream = match config.sample_format() {
            cpal::SampleFormat::F32 => {
                let cfg: cpal::StreamConfig = config.clone().into();
                device
                    .build_input_stream(
                        &cfg,
                        move |data: &[f32], _| {
                            if running.load(Ordering::Relaxed) {
                                if let Ok(mut buf) = buffer.lock() {
                                    buf.extend_from_slice(data);
                                }
                            }
                        },
                        err_fn,
                        None,
                    )
                    .map_err(|e| AudioError::Capture(e.to_string()))?
            }
            cpal::SampleFormat::I16 => {
                let cfg: cpal::StreamConfig = config.clone().into();
                device
                    .build_input_stream(
                        &cfg,
                        move |data: &[i16], _| {
                            if running.load(Ordering::Relaxed) {
                                if let Ok(mut buf) = buffer.lock() {
                                    buf.extend(data.iter().map(|s| *s as f32 / 32768.0));
                                }
                            }
                        },
                        err_fn,
                        None,
                    )
                    .map_err(|e| AudioError::Capture(e.to_string()))?
            }
            cpal::SampleFormat::U16 => {
                let cfg: cpal::StreamConfig = config.clone().into();
                device
                    .build_input_stream(
                        &cfg,
                        move |data: &[u16], _| {
                            if running.load(Ordering::Relaxed) {
                                if let Ok(mut buf) = buffer.lock() {
                                    buf.extend(data.iter().map(|s| (*s as f32 / 32768.0) - 1.0));
                                }
                            }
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
        self.running.store(false, Ordering::Relaxed);
        self.stop_stream();
        let samples = self
            .buffer
            .lock()
            .map_err(|e| AudioError::Capture(e.to_string()))?
            .drain(..)
            .collect::<Vec<_>>();
        let rate = *self
            .source_rate
            .lock()
            .map_err(|e| AudioError::Capture(e.to_string()))?;
        let channels = *self
            .source_channels
            .lock()
            .map_err(|e| AudioError::Capture(e.to_string()))?;
        Ok(AudioChunk {
            sample_rate_hz: TARGET_SAMPLE_RATE_HZ,
            channels: TARGET_CHANNELS,
            pcm: resample_to_16k_mono(&samples, rate, channels),
        })
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    fn stop_stream(&mut self) {
        self.stream = StreamSlot(None);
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
