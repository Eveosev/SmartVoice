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
    /// Reserved for M5. Every B1 backend reports `false`.
    pub stream: bool,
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
