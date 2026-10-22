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
    /// Whisper reports `Rolling` (M1-5). The MLX sidecar reports `Native`
    /// once it can speak `/v1/realtime` (M1-7).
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
    /// Default is batch-only. Whisper overrides this for Rolling.
    fn open_stream(
        &self,
        cfg: crate::stream::StreamConfig,
    ) -> Result<Box<dyn crate::stream::AsrStream>, BackendError> {
        let _ = cfg;
        Err(BackendError::unsupported("边说边出字"))
    }
    fn cancel_inference(&self) {}
    fn arm_final_budget(&self, budget: std::time::Duration) {
        let _ = budget;
    }
    fn clear_final_budget(&self) {}
    fn final_threads(&self) -> i32 {
        0
    }
    /// Load the draft model on a background thread. The context stays resident.
    fn preload_draft(&self, path: &std::path::Path) {
        let _ = path;
    }
    /// The in-flight decode never returned. Install a fresh context and release
    /// the GPU permit so the next press does not wait on it. The stuck call is
    /// left running; its context is not freed.
    fn abandon_stuck(&self) {}
    /// Retire a captured adapter after the manager has installed its replacement.
    fn retire(&self) {
        self.abandon_stuck();
    }
    /// Final-pass context. `false` stays on CPU and does not take the GPU permit.
    fn set_compute_gpu(&self, gpu: bool) {
        let _ = gpu;
    }
    /// Draft context. Independent of the final pass.
    fn set_draft_gpu(&self, gpu: bool) {
        let _ = gpu;
    }
    /// The draft loads its own whisper context and keeps it for the process
    /// lifetime. `share_resident` is ignored: the final pass must not wait on
    /// the draft's context, and release must not free it.
    fn open_stream_at(
        &self,
        path: &std::path::Path,
        model_name: &str,
        cfg: crate::stream::StreamConfig,
        share_resident: bool,
    ) -> Result<Box<dyn crate::stream::AsrStream>, BackendError> {
        let _ = (path, model_name, share_resident);
        self.open_stream(cfg)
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
