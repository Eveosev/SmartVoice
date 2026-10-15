//! Speech recognition backends.
//!
//! Default path (LOCAL_PLAN): whisper.cpp via whisper-rs.
//! Optional path: omni model via a local OpenAI-compatible server.

mod download;
mod manifest;
mod tokens;
mod whisper;

pub use tokens::{align_token_confidences, is_special_token, span_confidence};

pub use download::{
    check_existing, default_models_dir, ensure_model, platform_cache_models_dir, resolve_model,
    status_for, xdg_cache_models_dir, ModelSearch, ModelSource, ModelStatus,
};
pub use manifest::{default_model_id, listed_asr_models, ModelSpec, MANIFEST_TOML};
pub use whisper::WhisperCppBackend;

/// Default whisper language when settings omit a value.
pub const DEFAULT_LANGUAGE: &str = "zh";
/// Biases whisper toward Simplified Chinese when `language=zh`.
pub const ZH_INITIAL_PROMPT: &str = "以下是简体中文的句子。";

/// `None` / empty → `zh`. `"auto"` → `None` (whisper auto-detect).
pub fn resolve_language_hint(language: Option<&str>) -> Option<String> {
    match language.map(str::trim).filter(|s| !s.is_empty()) {
        None => Some(DEFAULT_LANGUAGE.into()),
        Some("auto") => None,
        Some(lang) => Some(lang.to_ascii_lowercase()),
    }
}

pub fn resolve_initial_prompt(language: Option<&str>) -> Option<String> {
    match resolve_language_hint(language).as_deref() {
        Some("zh") | Some("zh-cn") | Some("chinese") => Some(ZH_INITIAL_PROMPT.into()),
        _ => None,
    }
}

use serde::{Deserialize, Serialize};
use smartvoice_audio::AudioChunk;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AsrError {
    #[error("backend not configured")]
    NotConfigured,
    #[error("model missing: {0}")]
    ModelMissing(String),
    #[error("hash mismatch for {0}: expected {1}, got {2}")]
    HashMismatch(String, String, String),
    #[error("download failed: {0}")]
    Download(String),
    #[error("inference failed: {0}")]
    Inference(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AsrBackendKind {
    WhisperCpp,
    SenseVoice,
    /// Local OpenAI-compatible / realtime server (MiniCPM-o, vLLM-Omni, llama-server).
    OmniServer,
    Scripted,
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

/// One whisper token projected onto `Transcript.text` (character offsets).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TokenConf {
    pub text: String,
    pub prob: f32,
    /// Inclusive start, exclusive end, in Unicode scalars of `Transcript.text`.
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Transcript {
    pub text: String,
    pub detected_language: Option<String>,
    pub segments: Vec<TranscriptSegment>,
    /// Empty when the backend has no token probabilities (scripted, or the
    /// confidence-weighting path is not reading them).
    #[serde(default)]
    pub tokens: Vec<TokenConf>,
}

pub trait AsrBackend: Send + Sync {
    fn kind(&self) -> AsrBackendKind;
    fn transcribe(&self, audio: &AudioChunk, req: &AsrRequest) -> Result<Transcript, AsrError>;
    /// Streaming hook (M5). Default: no-op.
    fn feed_stable_hotwords(&self, _hotwords: &[String]) {}
}

/// Returns a fixed transcript. Used in unit tests (no model).
#[derive(Debug, Clone)]
pub struct ScriptedBackend {
    pub text: String,
    pub tokens: Vec<TokenConf>,
}

impl ScriptedBackend {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tokens: Vec::new(),
        }
    }
}

impl AsrBackend for ScriptedBackend {
    fn kind(&self) -> AsrBackendKind {
        AsrBackendKind::Scripted
    }

    fn transcribe(&self, _audio: &AudioChunk, _req: &AsrRequest) -> Result<Transcript, AsrError> {
        Ok(Transcript {
            text: self.text.clone(),
            detected_language: Some("en".into()),
            segments: vec![],
            tokens: self.tokens.clone(),
        })
    }
}

#[derive(Debug, Default)]
pub struct SenseVoiceBackend;

impl AsrBackend for SenseVoiceBackend {
    fn kind(&self) -> AsrBackendKind {
        AsrBackendKind::SenseVoice
    }

    fn transcribe(&self, _audio: &AudioChunk, _req: &AsrRequest) -> Result<Transcript, AsrError> {
        Err(AsrError::NotConfigured)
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

/// Pick a backend from settings. Default is an unconfigured whisper handle.
pub fn default_backend() -> Box<dyn AsrBackend> {
    Box::new(WhisperCppBackend::unconfigured())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripted_returns_text() {
        let asr = ScriptedBackend::new("hello");
        let t = asr
            .transcribe(&AudioChunk::empty(), &AsrRequest::default())
            .unwrap();
        assert_eq!(t.text, "hello");
    }

    #[test]
    fn unconfigured_whisper_errors() {
        let asr = WhisperCppBackend::unconfigured();
        let err = asr
            .transcribe(&AudioChunk::empty(), &AsrRequest::default())
            .unwrap_err();
        assert!(matches!(
            err,
            AsrError::NotConfigured | AsrError::ModelMissing(_)
        ));
    }

    #[test]
    fn manifest_lists_default_base() {
        assert_eq!(default_model_id(), "whisper-base");
        let ids: Vec<_> = listed_asr_models().into_iter().map(|m| m.id).collect();
        assert!(ids.contains(&"whisper-tiny".into()));
        assert!(ids.contains(&"whisper-base".into()));
        assert!(ids.contains(&"whisper-small".into()));
    }

    #[test]
    fn language_defaults_to_zh_not_auto() {
        assert_eq!(resolve_language_hint(None).as_deref(), Some("zh"));
        assert_eq!(resolve_language_hint(Some("")).as_deref(), Some("zh"));
        assert_eq!(resolve_language_hint(Some("auto")), None);
        assert_eq!(resolve_language_hint(Some("en")).as_deref(), Some("en"));
        assert_eq!(
            resolve_initial_prompt(None).as_deref(),
            Some(ZH_INITIAL_PROMPT)
        );
        assert!(resolve_initial_prompt(Some("en")).is_none());
        assert!(resolve_initial_prompt(Some("auto")).is_none());
    }
}
