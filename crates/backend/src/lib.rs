//! ASR and polish backends behind one status machine.
//!
//! `docs/BACKEND_DESIGN.md` §14 sketches these modules under
//! `apps/desktop/src-tauri/src/backend/`. They live in this crate instead:
//! dictation runs in `smartvoice-core`, and that crate cannot depend on the
//! Tauri shell. The desktop process only forwards commands and the
//! `backend://status` event.
//!
//! B1 wraps the existing in-process whisper.cpp path and the existing
//! OpenAI-compatible polish client. It does not change when audio is captured
//! or where text is pasted.

mod error;
mod fallback;
mod hardware;
mod health;
mod manager;
mod ollama;
mod omni;
mod openai_http;
mod pending;
mod rolling;
mod runtime;
mod secrets;
mod select;
mod sherpa;
mod state;
mod stream;
mod traits;
mod types;
mod whisper;

pub use error::{
    auth_info, connect_info, describe, info_for_asr, redact_secrets, BackendError,
    BackendErrorInfo, ErrorCode, UserAction,
};
pub use hardware::{detect_hardware, host_info};
pub use health::{CacheRead, HealthCache, ProgressThrottle, STATUS_PROGRESS_MIN_GAP};
pub use manager::{
    BackendConfig, BackendManager, BackendProfile, DictateReport, FallbackEffects, LocalCaptureJob,
    SettingsPatch, StatusListener,
};
pub use omni::{
    located_omni_model, OmniListener, OmniPhase, OmniSnapshot, OmniStart, OmniSupervisor,
};
pub use openai_http::{ClientConfig, OpenAiCompatClient};
pub use rolling::{backoff_hop, plan_window, RollingStream, WindowInput, WindowPlan};
pub use runtime::block_on;
pub use secrets::{
    endpoint_account, secret_hint, MemorySecretStore, OsSecretStore, SecretStore, ASR_KEY_ACCOUNT,
    KEYCHAIN_SERVICE, LLM_KEY_ACCOUNT,
};
pub use select::{select_backends, SelectedBackends};
pub use state::{
    backoff_base_ms, backoff_delay_ms, Machine, MachineInput, ServiceOrigin, TransitionFx,
    CRASH_LOOP_LIMIT, CRASH_WINDOW_MS,
};
pub use stream::{
    negotiate_local_omni, negotiate_stream, prefer_stream, selected_stream_cap,
    session_stream_choice, AsrStream, HotwordDelta, Hypothesis, StreamConfig, StreamMode,
    StreamStats, BATCH_FALLBACK_NOTICE, OMNI_WHISPER_FALLBACK_NOTICE,
};
pub use traits::{AsrBackend, AsrCaps, LlmBackend, PrepareOpts, PrepareReason, StreamCap};
pub use types::*;
pub use whisper::{first_present_ggml, ggml_present, legacy_asr_request, WhisperInProc};

/// Tauri event emitted when [`BackendStatus`] changes. Progress ticks are at most 4 Hz.
pub const STATUS_EVENT: &str = "backend://status";
