//! Wire types from `docs/BACKEND_DESIGN.md` §10.2 and §10.4.

use std::sync::Arc;
use std::time::Instant;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::BackendErrorInfo;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Asr,
    Llm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendState {
    Unconfigured,
    Downloading,
    Loading,
    Ready,
    IdleUnloaded,
    Unavailable,
    AwaitingFallbackConfirm,
    DegradedLocal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FallbackPolicy {
    Ask,
    Always,
    Never,
}

impl FallbackPolicy {
    pub fn parse(value: &str) -> Self {
        match value.trim() {
            "always" => Self::Always,
            "never" => Self::Never,
            _ => Self::Ask,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Always => "always",
            Self::Never => "never",
        }
    }
}

/// `backend_fallback_decide` decision. `open_settings` does not change the machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FallbackDecision {
    Local,
    RetryLater,
    OpenSettings,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TestStep {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TestReport {
    pub ok: bool,
    pub steps: Vec<TestStep>,
    pub rtt_ms: u64,
    pub error: Option<BackendErrorInfo>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct FallbackDecideReport {
    pub state: BackendState,
    pub policy: FallbackPolicy,
    pub processed: u32,
    pub notice: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredAudio {
    pub history_id: String,
    pub transcript: String,
    pub model: String,
    pub notice: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    WhisperInproc,
    SherpaOnnx,
    MlxSidecar,
    LanServer,
    CloudOpenai,
    Ollama,
}

impl BackendKind {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "whisper_inproc" => Some(Self::WhisperInproc),
            "sherpa_onnx" => Some(Self::SherpaOnnx),
            "mlx_sidecar" => Some(Self::MlxSidecar),
            "lan_server" => Some(Self::LanServer),
            "cloud_openai" => Some(Self::CloudOpenai),
            "ollama" => Some(Self::Ollama),
            _ => None,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::WhisperInproc => "本机 whisper",
            Self::SherpaOnnx => "本机 sherpa-onnx",
            Self::MlxSidecar => "本机 MLX",
            Self::LanServer => "局域网服务",
            Self::CloudOpenai => "云端接口",
            Self::Ollama => "Ollama",
        }
    }

    pub fn is_user_url(self) -> bool {
        matches!(self, Self::LanServer | Self::CloudOpenai)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::WhisperInproc => "whisper_inproc",
            Self::SherpaOnnx => "sherpa_onnx",
            Self::MlxSidecar => "mlx_sidecar",
            Self::LanServer => "lan_server",
            Self::CloudOpenai => "cloud_openai",
            Self::Ollama => "ollama",
        }
    }
}

/// Stable id, `kind:model` (for example `whisper_inproc:whisper-base`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendId(pub String);

impl BackendId {
    pub fn new(kind: BackendKind, model: &str) -> Self {
        Self(format!("{}:{}", kind.as_str(), model))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BackendStatus {
    pub role: Role,
    pub backend_id: String,
    pub kind: BackendKind,
    pub state: BackendState,
    pub model: Option<String>,
    pub progress: Option<f32>,
    pub eta_ms: Option<u64>,
    pub eta_is_estimate: bool,
    pub error: Option<BackendErrorInfo>,
    pub retry_in_ms: Option<u64>,
    pub fallback_active: bool,
    pub updated_at: DateTime<Utc>,
    pub seq: u64,
}

/// PCM handed to an ASR backend.
///
/// The design sketch uses `pcm: Arc<[f32]>`. B1 keeps the capture buffer as
/// 16-bit samples so whisper.cpp's own integer-to-float conversion stays the
/// only one on the dictate path.
#[derive(Debug, Clone)]
pub struct AsrRequest {
    pub pcm_i16: Arc<[i16]>,
    pub sample_rate: u32,
    pub language: String,
    pub initial_prompt: Option<String>,
    pub hotwords: Vec<String>,
    pub deadline: Instant,
    pub session_id: Uuid,
}

impl AsrRequest {
    pub(crate) fn for_capabilities(mut self, caps: &crate::traits::AsrCaps) -> Self {
        if !caps.hotwords {
            self.hotwords.clear();
        }
        if !caps.prompt {
            self.initial_prompt = None;
        }
        self
    }

    pub fn from_capture(
        audio: &smartvoice_audio::AudioChunk,
        legacy: &smartvoice_asr::AsrRequest,
    ) -> Self {
        Self {
            pcm_i16: Arc::from(audio.pcm.as_slice()),
            sample_rate: audio.sample_rate_hz,
            language: legacy
                .language_hint
                .clone()
                .filter(|lang| !lang.is_empty())
                .unwrap_or_else(|| "auto".into()),
            initial_prompt: legacy.initial_prompt.clone(),
            hotwords: legacy.hotwords.clone(),
            deadline: Instant::now(),
            session_id: Uuid::new_v4(),
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Segment {
    pub text: String,
    pub stable: bool,
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
pub struct Timings {
    pub record_ms: u64,
    pub wait_ready_ms: u64,
    pub upload_ms: u64,
    pub asr_ms: u64,
    pub kb_ms: u64,
    pub polish_ms: u64,
    pub total_ms: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AsrResult {
    pub text: String,
    pub segments: Vec<Segment>,
    pub backend_id: String,
    pub used_fallback: bool,
    pub timings: Timings,
    /// Copied from whisper so KB retrieval sees the same language hint as before.
    pub detected_language: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub transcript: String,
    pub system_prompt: String,
    pub entity_cards: Vec<smartvoice_kb::EntityCard>,
    pub extra_context: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ChatResult {
    pub text: String,
    pub model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HardwareInfo {
    pub arch: String,
    pub os: String,
    pub apple_silicon: bool,
    pub mem_bytes: Option<u64>,
}

/// What the models page shows in the service column. Secrets are not included.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostInfo {
    pub chip: String,
    pub mem_bytes: Option<u64>,
    pub free_disk_bytes: Option<u64>,
    pub accel: String,
    pub models_dir: String,
    pub arch: String,
    pub os: String,
    pub apple_silicon: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_states_serialize_snake_case() {
        assert_eq!(
            serde_json::to_string(&BackendKind::WhisperInproc).unwrap(),
            "\"whisper_inproc\""
        );
        assert_eq!(BackendKind::CloudOpenai.as_str(), "cloud_openai");
        assert_eq!(
            serde_json::to_string(&BackendState::AwaitingFallbackConfirm).unwrap(),
            "\"awaiting_fallback_confirm\""
        );
        assert_eq!(
            serde_json::to_string(&BackendState::IdleUnloaded).unwrap(),
            "\"idle_unloaded\""
        );
        assert_eq!(
            serde_json::to_string(&BackendState::DegradedLocal).unwrap(),
            "\"degraded_local\""
        );
        assert_eq!(serde_json::to_string(&Role::Asr).unwrap(), "\"asr\"");
        assert_eq!(serde_json::to_string(&Role::Llm).unwrap(), "\"llm\"");
        assert_eq!(
            serde_json::to_string(&FallbackPolicy::Ask).unwrap(),
            "\"ask\""
        );
        let parsed: BackendKind = serde_json::from_str("\"ollama\"").unwrap();
        assert_eq!(parsed, BackendKind::Ollama);
    }

    #[test]
    fn status_json_uses_the_documented_field_names() {
        let status = BackendStatus {
            role: Role::Asr,
            backend_id: "whisper_inproc:whisper-base".into(),
            kind: BackendKind::WhisperInproc,
            state: BackendState::Loading,
            model: Some("whisper-base".into()),
            progress: Some(0.5),
            eta_ms: None,
            eta_is_estimate: false,
            error: None,
            retry_in_ms: None,
            fallback_active: false,
            updated_at: DateTime::parse_from_rfc3339("2026-10-16T07:55:00Z")
                .unwrap()
                .with_timezone(&Utc),
            seq: 1842,
        };
        let json = serde_json::to_value(&status).unwrap();
        for key in [
            "role",
            "backend_id",
            "kind",
            "state",
            "model",
            "progress",
            "eta_ms",
            "eta_is_estimate",
            "error",
            "retry_in_ms",
            "fallback_active",
            "updated_at",
            "seq",
        ] {
            assert!(json.get(key).is_some(), "missing {key}");
        }
        assert_eq!(json["state"], "loading");
        assert_eq!(json["kind"], "whisper_inproc");
        assert_eq!(json["seq"], 1842);
        assert_eq!(json["fallback_active"], false);
        assert!(json["updated_at"].as_str().unwrap().contains("T"));
    }

    #[test]
    fn capture_request_roundtrips_language_prompt_and_hotwords() {
        let audio = smartvoice_audio::AudioChunk {
            sample_rate_hz: 16_000,
            channels: 1,
            pcm: vec![1, -2, 3],
        };
        let legacy = smartvoice_asr::AsrRequest {
            language_hint: Some("zh".into()),
            hotwords: vec!["通富微电".into()],
            initial_prompt: Some("以下是简体中文的句子。".into()),
        };
        let design = AsrRequest::from_capture(&audio, &legacy);
        assert_eq!(design.pcm_i16.as_ref(), &[1, -2, 3]);
        let back = crate::legacy_asr_request(&design);
        assert_eq!(back.language_hint.as_deref(), Some("zh"));
        assert_eq!(back.hotwords, legacy.hotwords);
        assert_eq!(back.initial_prompt, legacy.initial_prompt);

        let auto = smartvoice_asr::AsrRequest {
            language_hint: None,
            ..legacy
        };
        let design = AsrRequest::from_capture(&audio, &auto);
        assert_eq!(design.language, "auto");
        assert_eq!(crate::legacy_asr_request(&design).language_hint, None);
    }
}
