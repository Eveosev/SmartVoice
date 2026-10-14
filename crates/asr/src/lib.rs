//! Speech recognition backends.
//!
//! Default path (LOCAL_PLAN): whisper.cpp or SenseVoice + a small text LLM.
//! Optional path: omni model (e.g. MiniCPM-o) via a local OpenAI-compatible server.

use serde::{Deserialize, Serialize};
use smartvoice_audio::AudioChunk;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AsrError {
    #[error("backend not configured")]
    NotConfigured,
    #[error("model missing: {0}")]
    ModelMissing(String),
    #[error("inference failed: {0}")]
    Inference(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AsrBackendKind {
    WhisperCpp,
    SenseVoice,
    /// Local OpenAI-compatible / realtime server (MiniCPM-o, vLLM-Omni, llama-server).
    OmniServer,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AsrRequest {
    pub language_hint: Option<String>,
    /// Hotwords from the knowledge base (phase-1 updates).
    pub hotwords: Vec<String>,
    pub initial_prompt: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptSegment {
    pub text: String,
    pub stable: bool,
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Transcript {
    pub text: String,
    pub detected_language: Option<String>,
    pub segments: Vec<TranscriptSegment>,
}

pub trait AsrBackend: Send + Sync {
    fn kind(&self) -> AsrBackendKind;
    fn transcribe(&self, audio: &AudioChunk, req: &AsrRequest) -> Result<Transcript, AsrError>;
    /// Streaming hook (M5). Default: no-op.
    fn feed_stable_hotwords(&self, _hotwords: &[String]) {}
}

#[derive(Debug, Default)]
pub struct WhisperCppBackend;

impl AsrBackend for WhisperCppBackend {
    fn kind(&self) -> AsrBackendKind {
        AsrBackendKind::WhisperCpp
    }

    fn transcribe(&self, _audio: &AudioChunk, _req: &AsrRequest) -> Result<Transcript, AsrError> {
        Ok(Transcript::default())
    }
}

#[derive(Debug, Default)]
pub struct SenseVoiceBackend;

impl AsrBackend for SenseVoiceBackend {
    fn kind(&self) -> AsrBackendKind {
        AsrBackendKind::SenseVoice
    }

    fn transcribe(&self, _audio: &AudioChunk, _req: &AsrRequest) -> Result<Transcript, AsrError> {
        Ok(Transcript::default())
    }
}

#[derive(Debug, Clone)]
pub struct OmniServerBackend {
    pub base_url: String,
}

impl Default for OmniServerBackend {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:8000/v1".into(),
        }
    }
}

impl AsrBackend for OmniServerBackend {
    fn kind(&self) -> AsrBackendKind {
        AsrBackendKind::OmniServer
    }

    fn transcribe(&self, _audio: &AudioChunk, _req: &AsrRequest) -> Result<Transcript, AsrError> {
        Err(AsrError::NotConfigured)
    }
}

/// Pick a backend from settings. Default is whisper.cpp (tier a).
pub fn default_backend() -> Box<dyn AsrBackend> {
    Box::new(WhisperCppBackend)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whisper_returns_empty_transcript() {
        let asr = WhisperCppBackend;
        let t = asr
            .transcribe(&AudioChunk::empty(), &AsrRequest::default())
            .unwrap();
        assert!(t.text.is_empty());
    }
}
