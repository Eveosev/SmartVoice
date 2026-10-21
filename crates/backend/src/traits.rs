//! `AsrBackend` and `LlmBackend` from `docs/BACKEND_DESIGN.md` §3.

use async_trait::async_trait;

use crate::error::{BackendError, BackendErrorInfo};
use crate::types::{
    AsrRequest, AsrResult, BackendId, BackendKind, BackendState, ChatRequest, ChatResult,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsrCaps {
    pub hotwords: bool,
    pub prompt: bool,
    pub languages: Vec<String>,
    /// `None` until a streaming adapter exists. Whisper reports `Rolling`
    /// only after `RollingWhisperStream` (M1-5). The MLX sidecar reports
    /// `Native` once it can speak `/v1/realtime`.
    pub stream: StreamCap,
}

/// How far a backend can stream. Serialized as `none` / `rolling` / `native`,
/// and still accepts the old bool (`false` = none, `true` = native).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamCap {
    None,
    Rolling,
    Native,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrepareReason {
    Launch,
    Hotkey,
    User,
    Switch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrepareOpts {
    pub reason: PrepareReason,
    /// When set, whisper loads the ggml file and runs a short silent inference.
    pub warmup: bool,
}

#[derive(Debug, Clone)]
pub struct BackendHealth {
    pub state: BackendState,
    pub progress: Option<f32>,
    pub eta_ms: Option<u64>,
    pub error: Option<BackendErrorInfo>,
}

#[async_trait]
pub trait AsrBackend: Send + Sync {
    fn id(&self) -> &BackendId;
    fn kind(&self) -> BackendKind;
    fn capabilities(&self) -> AsrCaps;
    /// Whisper resolves ggml files through `ModelSearch` before `transcribe`.
    /// Test doubles return false and skip that step.
    fn resolves_models(&self) -> bool {
        false
    }
    async fn health(&self) -> BackendHealth;
    async fn prepare(&self, opts: PrepareOpts) -> Result<(), BackendError>;
    async fn transcribe(&self, req: AsrRequest) -> Result<AsrResult, BackendError>;
    async fn unload(&self) -> Result<(), BackendError>;
    /// Press holds the resident context. A new model path waits until this is false.
    fn set_session_live(&self, live: bool) {
        let _ = live;
    }
    /// Default is batch-only. M1-5 and M1-7 override this.
    fn open_stream(
        &self,
        cfg: crate::stream::StreamConfig,
    ) -> Result<Box<dyn crate::stream::AsrStream>, BackendError> {
        let _ = cfg;
        Err(BackendError::unsupported("边说边出字"))
    }
}

#[async_trait]
pub trait LlmBackend: Send + Sync {
    fn id(&self) -> &BackendId;
    fn kind(&self) -> BackendKind;
    async fn health(&self) -> BackendHealth;
    async fn prepare(&self, opts: PrepareOpts) -> Result<(), BackendError>;
    async fn chat(&self, req: ChatRequest) -> Result<ChatResult, BackendError>;
    async fn unload(&self) -> Result<(), BackendError>;
}
