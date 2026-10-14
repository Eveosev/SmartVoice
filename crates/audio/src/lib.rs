//! Microphone capture for SmartVoice.
//!
//! Target format: 16 kHz, mono, 16-bit PCM. Optional VAD and chunking live here
//! later (M1). No Opus upload path — local backends consume PCM directly.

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
}

/// Placeholder capture handle. Real implementation will use cpal (M1).
#[derive(Debug, Default)]
pub struct AudioCapture {
    running: bool,
}

impl AudioCapture {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn start(&mut self) -> Result<(), AudioError> {
        self.running = true;
        Ok(())
    }

    pub fn stop(&mut self) -> Result<AudioChunk, AudioError> {
        self.running = false;
        Ok(AudioChunk::empty())
    }

    pub fn is_running(&self) -> bool {
        self.running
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
    fn capture_start_stop() {
        let mut cap = AudioCapture::new();
        cap.start().unwrap();
        assert!(cap.is_running());
        let chunk = cap.stop().unwrap();
        assert!(!cap.is_running());
        assert!(chunk.pcm.is_empty());
    }
}
