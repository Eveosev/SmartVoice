//! Routes dictate calls to the active ASR and polish adapters and publishes status.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::Utc;
use smartvoice_asr::{ensure_model, looks_like_whisper_model, AsrError, ModelSearch};
use smartvoice_audio::AudioChunk;
use smartvoice_llm::{LlmError, PolishRequest, PolishResponse};

use crate::error::{
    connect_info, describe, info_for_asr, BackendError, BackendErrorInfo, ErrorCode,
};
use crate::fallback::{decide, note_unreachable, validate_asr_choice};
use crate::health::ProgressThrottle;
use crate::ollama::OllamaLlm;
use crate::omni::{OmniListener, OmniSnapshot, OmniStart, OmniSupervisor};
use crate::openai_http::{cached_health, ClientConfig, OpenAiCompatClient, ProbeCache};
use crate::pending::PendingQueue;
use crate::runtime::block_on;
use crate::state::{Machine, MachineInput, ServiceOrigin};
use crate::stream::{AsrStream, StreamConfig};
use crate::traits::{AsrBackend, PrepareOpts, PrepareReason};
use crate::types::{
    AsrRequest, AsrResult, BackendKind, BackendState, BackendStatus, FallbackDecideReport,
    FallbackDecision, FallbackPolicy, RecoveredAudio, Role, TestReport, TestStep,
};
use crate::whisper::{first_present_ggml, ggml_present, WhisperInProc};

pub type StatusListener = Arc<dyn Fn(BackendStatus) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendConfig {
    pub asr_model: String,
    pub llm_enabled: bool,
    pub llm_endpoint: String,
    pub llm_model: String,
}

/// Diff the engine already computed. Hotkey-only saves pass both `*_changed` flags false.
pub struct SettingsPatch<'a> {
    pub asr_model: &'a str,
    pub asr_changed: bool,
    pub llm_enabled: bool,
    pub llm_endpoint: &'a str,
    pub llm_model: &'a str,
    pub llm_changed: bool,
}

/// Selected ASR/LLM endpoints. The API key is in memory for the process only.
pub struct BackendProfile {
    pub asr_kind: BackendKind,
    pub asr_model: String,
    pub asr_endpoint: String,
    pub asr_remote_model: String,
    pub asr_api_key: Option<String>,
    pub allow_cloud_audio_upload: bool,
    pub fallback_policy: FallbackPolicy,
    pub fallback_model: String,
    pub pending_max_items: usize,
    pub pending_dir: PathBuf,
    pub llm_enabled: bool,
    pub llm_kind: BackendKind,
    pub llm_endpoint: String,
    pub llm_model: String,
    pub llm_api_key: Option<String>,
    pub llm_timeout: Duration,
    pub llm_temperature: f32,
    /// When set, local fallback uses this adapter instead of whisper.cpp.
    pub fallback_backend: Option<Arc<dyn AsrBackend>>,
}

/// Result of one dictate turn. `Paste` is the unchanged local-whisper path.
/// `Saved` is buffered or recovered audio and must not be injected.
pub struct FallbackEffects {
    pub report: FallbackDecideReport,
    pub recovered: Vec<RecoveredAudio>,
}

pub enum DictateReport {
    Paste {
        transcript: smartvoice_asr::Transcript,
        recovered: Vec<RecoveredAudio>,
    },
    Saved {
        transcript: String,
        refined: String,
        audio_path: Option<PathBuf>,
        model: String,
        notice: String,
        dropped_history_ids: Vec<String>,
    },
}

impl Default for BackendConfig {
    fn default() -> Self {
        let llm = smartvoice_llm::OpenAiCompatibleBackend::default();
        Self {
            asr_model: "whisper-base".into(),
            llm_enabled: false,
            llm_endpoint: llm.base_url,
            llm_model: llm.model,
        }
    }
}

struct Inner {
    asr: Arc<dyn AsrBackend>,
    llm: Arc<dyn crate::traits::LlmBackend>,
    whisper_path: Option<Arc<Mutex<Option<PathBuf>>>>,
    asr_machine: Machine,
    llm_machine: Machine,
    asr_error: Option<BackendErrorInfo>,
    llm_error: Option<BackendErrorInfo>,
    asr_snapshot: Option<BackendStatus>,
    llm_snapshot: Option<BackendStatus>,
    asr_model: String,
    llm_enabled: bool,
    llm_endpoint: String,
    llm_model: String,
    download_progress: Option<f32>,
    seq: u64,
    throttle: ProgressThrottle,
    listener: Option<StatusListener>,
    network_probes: u32,
    asr_kind: BackendKind,
    asr_endpoint: String,
    asr_remote_model: String,
    asr_api_key: Option<String>,
    allow_cloud_audio_upload: bool,
    fallback_model: String,
    pending: PendingQueue,
    remote: Option<OpenAiCompatClient>,
    probe_cache: ProbeCache,
    llm_kind: BackendKind,
    llm_api_key: Option<String>,
    llm_timeout: Duration,
    llm_temperature: f32,
    /// True from press until the session ends. Model replacement waits.
    dictation_live: bool,
    /// Model id requested while `dictation_live`. Applied on release.
    pending_model: Option<String>,
    config_epoch: u64,
}

impl Inner {
    fn machine_mut(&mut self, role: Role) -> &mut Machine {
        match role {
            Role::Asr => &mut self.asr_machine,
            Role::Llm => &mut self.llm_machine,
        }
    }

    fn error_slot(&mut self, role: Role) -> &mut Option<BackendErrorInfo> {
        match role {
            Role::Asr => &mut self.asr_error,
            Role::Llm => &mut self.llm_error,
        }
    }

    fn snapshot(&self, role: Role) -> BackendStatus {
        let (machine, backend_id, kind, model, error, progress) = match role {
            Role::Asr => {
                let model = if matches!(
                    self.asr_kind,
                    BackendKind::WhisperInproc | BackendKind::SherpaOnnx
                ) {
                    self.asr_model.clone()
                } else {
                    self.asr_remote_model.clone()
                };
                (
                    &self.asr_machine,
                    crate::types::BackendId::new(self.asr_kind, &model).0,
                    self.asr_kind,
                    model,
                    self.asr_error.clone(),
                    if self.asr_machine.state == BackendState::Downloading {
                        self.download_progress
                    } else {
                        None
                    },
                )
            }
            Role::Llm => (
                &self.llm_machine,
                crate::types::BackendId::new(self.llm_kind, &self.llm_model).0,
                self.llm_kind,
                self.llm_model.clone(),
                self.llm_error.clone(),
                None,
            ),
        };
        BackendStatus {
            role,
            backend_id,
            kind,
            state: machine.state,
            model: Some(model).filter(|value| !value.is_empty()),
            progress,
            eta_ms: None,
            eta_is_estimate: false,
            error: if machine.last_error.is_some() {
                error
            } else {
                None
            },
            retry_in_ms: machine.retry_in_ms,
            fallback_active: machine.fallback_active,
            updated_at: Utc::now(),
            seq: 0,
        }
    }

    fn store(&mut self, role: Role, status: BackendStatus) {
        match role {
            Role::Asr => self.asr_snapshot = Some(status),
            Role::Llm => self.llm_snapshot = Some(status),
        }
    }

    fn stored_seq(&self, role: Role) -> Option<u64> {
        match role {
            Role::Asr => self.asr_snapshot.as_ref().map(|status| status.seq),
            Role::Llm => self.llm_snapshot.as_ref().map(|status| status.seq),
        }
    }
}

pub struct BackendManager {
    inner: Mutex<Inner>,
    /// Last device handed to the final context. Read while a decode is stuck.
    final_gpu: AtomicBool,
    omni: OmniSupervisor,
}

/// Pins the adapter and path before dispatch, so a late download cannot enter
/// the replacement runtime installed by recovery.
pub struct LocalCaptureJob {
    manager: Arc<BackendManager>,
    asr: Arc<dyn AsrBackend>,
    path: Option<Arc<Mutex<Option<PathBuf>>>>,
    epoch: u64,
}

impl LocalCaptureJob {
    pub fn finish_backend(&self) {
        {
            let mut guard = self.manager.lock();
            if guard.config_epoch != self.epoch || !Arc::ptr_eq(&guard.asr, &self.asr) {
                return;
            }
            guard.dictation_live = false;
        }
        self.clear_final_budget();
        self.asr.set_session_live(false);
    }

    pub fn arm_final_budget(&self, budget: Duration) {
        self.asr.arm_final_budget(budget);
    }

    pub fn clear_final_budget(&self) {
        self.asr.clear_final_budget();
    }

    pub fn final_threads(&self) -> i32 {
        self.asr.final_threads()
    }

    pub fn execute(
        &self,
        audio: &AudioChunk,
        request: &smartvoice_asr::AsrRequest,
        model_id: &str,
        search: &ModelSearch,
        on_download: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<smartvoice_asr::Transcript, BackendError> {
        {
            let guard = self.manager.lock();
            if guard.config_epoch != self.epoch || !Arc::ptr_eq(&guard.asr, &self.asr) {
                return Err(AsrError::Inference("识别超时，请再试一次".into()).into());
            }
        }
        if self.asr.resolves_models() {
            let path = match ensure_model(model_id, search, |received, total| {
                on_download(received, total);
                let mut guard = self.manager.lock();
                if guard.config_epoch == self.epoch && Arc::ptr_eq(&guard.asr, &self.asr) {
                    guard.download_progress = total
                        .filter(|total| *total > 0)
                        .map(|total| (received as f32 / total as f32).clamp(0.0, 1.0));
                    guard.asr_machine.transition(MachineInput::DownloadStarted);
                }
            }) {
                Ok(path) => path,
                Err(err) => return self.finish(Err(err.into()), search.candidates().len()),
            };
            if let Some(cell) = &self.path {
                *cell.lock().unwrap_or_else(|err| err.into_inner()) = Some(path);
            }
        }
        let result = block_on(
            self.asr
                .transcribe(AsrRequest::from_capture(audio, request).for_capabilities(&self.asr.capabilities())),
        );
        self.finish(result, search.candidates().len())
    }

    fn finish(
        &self,
        result: Result<AsrResult, BackendError>,
        searched: usize,
    ) -> Result<smartvoice_asr::Transcript, BackendError> {
        {
            let mut guard = self.manager.lock();
            if guard.config_epoch != self.epoch || !Arc::ptr_eq(&guard.asr, &self.asr) {
                return Err(AsrError::Inference("识别超时，请再试一次".into()).into());
            }
            if result.is_ok() {
                guard.download_progress = None;
                guard.asr_machine.observe_success();
                guard.asr_error = None;
            } else if let Err(err) = &result {
                let info = match err {
                    BackendError::Asr(asr) => info_for_asr(asr, searched),
                    _ => describe(ErrorCode::Timeout, "", &err.to_string()),
                };
                guard.asr_machine.transition(MachineInput::RequestFailed {
                    code: info.code,
                    detail: info.detail.clone(),
                });
                guard.asr_error = Some(info);
            }
        }
        self.manager.publish(Role::Asr, false);
        result.map(to_transcript)
    }
}

impl BackendManager {
    pub fn from_settings(
        asr_model: &str,
        llm_enabled: bool,
        llm_endpoint: &str,
        llm_model: &str,
    ) -> Self {
        let selected = crate::select::select_backends(asr_model, llm_model, llm_endpoint);
        debug_assert_eq!(selected.asr_kind, BackendKind::WhisperInproc);
        debug_assert_eq!(selected.llm_kind, BackendKind::Ollama);
        let whisper = WhisperInProc::new(&selected.asr_model);
        let path = whisper.path_cell();
        let mut llm_machine = Machine::new(ServiceOrigin::InProc);
        if llm_enabled {
            // Optimistic: polish is selected, but launch does not dial the endpoint.
            llm_machine.enter_ready();
        }
        Self {
            inner: Mutex::new(Inner {
                asr: Arc::new(whisper),
                llm: Arc::new(OllamaLlm::new(&selected.llm_endpoint, &selected.llm_model)),
                whisper_path: Some(path),
                asr_machine: Machine::new(ServiceOrigin::InProc),
                llm_machine,
                asr_error: None,
                llm_error: None,
                asr_snapshot: None,
                llm_snapshot: None,
                asr_model: selected.asr_model.clone(),
                llm_enabled,
                llm_endpoint: selected.llm_endpoint,
                llm_model: selected.llm_model,
                download_progress: None,
                seq: 0,
                throttle: ProgressThrottle::default(),
                listener: None,
                network_probes: 0,
                asr_kind: BackendKind::WhisperInproc,
                asr_endpoint: String::new(),
                asr_remote_model: String::new(),
                asr_api_key: None,
                allow_cloud_audio_upload: false,
                fallback_model: selected.asr_model.clone(),
                pending: PendingQueue::new(std::env::temp_dir().join("smartvoice-pending"), 20),
                remote: None,
                probe_cache: ProbeCache::default(),
                llm_kind: BackendKind::Ollama,
                llm_api_key: None,
                llm_timeout: Duration::from_secs(3),
                llm_temperature: 0.2,
                dictation_live: false,
                pending_model: None,
                config_epoch: 0,
            }),
            final_gpu: AtomicBool::new(true),
            omni: OmniSupervisor::new(),
        }
    }

    pub fn from_parts(
        asr: Arc<dyn AsrBackend>,
        llm: Arc<dyn crate::traits::LlmBackend>,
        config: BackendConfig,
    ) -> Self {
        let mut llm_machine = Machine::new(ServiceOrigin::InProc);
        if config.llm_enabled {
            llm_machine.enter_ready();
        }
        let asr_kind = asr.kind();
        let llm_kind = llm.kind();
        Self {
            inner: Mutex::new(Inner {
                asr,
                llm,
                whisper_path: None,
                asr_machine: Machine::new(ServiceOrigin::InProc),
                llm_machine,
                asr_error: None,
                llm_error: None,
                asr_snapshot: None,
                llm_snapshot: None,
                asr_model: config.asr_model.clone(),
                llm_enabled: config.llm_enabled,
                llm_endpoint: config.llm_endpoint,
                llm_model: config.llm_model,
                download_progress: None,
                seq: 0,
                throttle: ProgressThrottle::default(),
                listener: None,
                network_probes: 0,
                asr_kind,
                asr_endpoint: String::new(),
                asr_remote_model: String::new(),
                asr_api_key: None,
                allow_cloud_audio_upload: false,
                fallback_model: config.asr_model.clone(),
                pending: PendingQueue::new(std::env::temp_dir().join("smartvoice-pending"), 20),
                remote: None,
                probe_cache: ProbeCache::default(),
                llm_kind,
                llm_api_key: None,
                llm_timeout: Duration::from_secs(3),
                llm_temperature: 0.2,
                dictation_live: false,
                pending_model: None,
                config_epoch: 0,
            }),
            final_gpu: AtomicBool::new(true),
            omni: OmniSupervisor::new(),
        }
    }

    pub fn set_listener(&self, listener: StatusListener) {
        self.lock().listener = Some(listener);
    }

    pub fn asr_model(&self) -> String {
        self.lock().asr_model.clone()
    }

    pub fn asr_kind(&self) -> BackendKind {
        self.lock().asr_kind
    }

    /// Whisper id used for the batch pass. Local omni does not replace it.
    pub fn batch_model_id(&self, requested: &str) -> String {
        let guard = self.lock();
        if guard.asr_kind == BackendKind::MlxSidecar {
            let fallback = guard.fallback_model.trim();
            if !fallback.is_empty() {
                return fallback.to_string();
            }
        }
        requested.to_string()
    }

    pub fn set_omni_listener(&self, listener: OmniListener) {
        self.omni.set_listener(listener);
    }

    pub fn omni_snapshot(&self) -> OmniSnapshot {
        self.omni.snapshot()
    }

    pub fn omni_native_ready(&self) -> bool {
        self.omni.native_ready()
    }

    pub fn start_omni(&self, req: OmniStart) -> Result<(), BackendError> {
        self.omni
            .start(req)
            .map_err(|message| BackendError::Failed {
                code: ErrorCode::SidecarSpawn,
                message_zh: message.clone(),
                detail: message,
            })
    }

    pub fn stop_omni(&self) {
        self.omni.stop();
    }

    pub fn fail_omni(&self, model_id: &str, message: &str) {
        self.omni.fail(model_id, message);
    }

    pub fn set_omni_idle_unload(&self, timeout: Option<Duration>) {
        self.omni.set_idle_unload(timeout);
    }

    pub fn touch_omni_activity(&self) {
        self.omni.touch_activity();
    }

    pub fn set_omni_busy(&self, busy: bool) {
        self.omni.set_busy(busy);
    }

    pub fn network_probes(&self) -> u32 {
        self.lock().network_probes
    }

    pub fn statuses(&self, role: Option<Role>) -> Vec<BackendStatus> {
        let guard = self.lock();
        let asr = guard
            .asr_snapshot
            .clone()
            .unwrap_or_else(|| guard.snapshot(Role::Asr));
        let llm = guard
            .llm_snapshot
            .clone()
            .unwrap_or_else(|| guard.snapshot(Role::Llm));
        match role {
            Some(Role::Asr) => vec![asr],
            Some(Role::Llm) => vec![llm],
            None => vec![asr, llm],
        }
    }

    pub fn refresh_initial(&self, search: &ModelSearch) {
        if !self.lock().asr_kind.is_user_url() {
            self.refresh_asr(search);
        }
        self.publish_llm_config();
    }

    pub fn refresh_asr(&self, search: &ModelSearch) {
        let model = self.lock().asr_model.clone();
        if model.trim().is_empty() {
            self.apply(Role::Asr, MachineInput::ClearConfig, None, false);
            return;
        }
        let present = if self.asr_kind() == BackendKind::SherpaOnnx {
            smartvoice_asr::find_model(&model)
                .is_some_and(|spec| smartvoice_asr::file_present(&spec, search).is_some())
                && smartvoice_asr::sherpa::runtime_library().is_ok_and(|p| p.is_file())
        } else {
            ggml_present(&model, search)
        };
        if present {
            {
                let mut guard = self.lock();
                guard.download_progress = None;
                guard.asr_machine.observe_success();
                guard.asr_error = None;
            }
            self.publish(Role::Asr, false);
            return;
        }
        let searched = search.candidates().len();
        let info = describe(ErrorCode::ModelNotFound, &searched.to_string(), "");
        self.apply(
            Role::Asr,
            MachineInput::ModelMissing { searched },
            Some(info),
            false,
        );
    }

    pub fn apply_settings(&self, patch: &SettingsPatch<'_>, search: &ModelSearch) {
        if patch.asr_changed {
            self.ensure_asr_model(patch.asr_model);
            self.refresh_asr(search);
        }
        if patch.llm_changed {
            self.sync_llm(patch.llm_enabled, patch.llm_endpoint, patch.llm_model);
        }
    }

    pub fn prepare(&self, role: Role, search: &ModelSearch) -> Result<(), BackendError> {
        match role {
            Role::Asr => {
                self.refresh_asr(search);
                let guard = self.lock();
                if guard.asr_machine.state == BackendState::Unconfigured {
                    let info = guard.asr_error.clone().unwrap_or_else(|| {
                        describe(ErrorCode::ModelNotFound, "0", "model file not found")
                    });
                    return Err(BackendError::failed(info));
                }
                let native = (guard.asr_kind == BackendKind::SherpaOnnx).then(|| guard.asr.clone());
                drop(guard);
                if let Some(asr) = native {
                    block_on(asr.prepare(PrepareOpts {
                        reason: PrepareReason::User,
                        warmup: false,
                    }))
                    .map_err(|err| self.note_transcribe_error(err, search.candidates().len()))?;
                }
                Ok(())
            }
            Role::Llm => self.prepare_llm(),
        }
    }

    pub fn unload(&self, role: Role) -> Result<(), BackendError> {
        match role {
            Role::Asr => {
                let asr = self.lock().asr.clone();
                block_on(asr.unload())?;
            }
            Role::Llm => {
                let llm = self.lock().llm.clone();
                block_on(llm.unload())?;
            }
        }
        self.apply(role, MachineInput::Unload, None, false);
        Ok(())
    }

    pub fn retry_now(&self, role: Role, search: &ModelSearch) -> Result<(), BackendError> {
        self.apply(role, MachineInput::RetryNow, None, false);
        self.prepare(role, search)
    }

    pub fn switch(
        &self,
        role: Role,
        kind: BackendKind,
        model: &str,
        endpoint: Option<&str>,
        search: &ModelSearch,
    ) -> Result<BackendStatus, BackendError> {
        if model.trim().is_empty() {
            return Err(BackendError::failed(describe(
                ErrorCode::NotConfigured,
                "",
                "empty model",
            )));
        }
        match (role, kind) {
            (Role::Asr, BackendKind::WhisperInproc) => {
                let defer = {
                    let guard = self.lock();
                    guard.dictation_live && guard.asr_model != model
                };
                if defer {
                    self.lock().pending_model = Some(model.to_string());
                    return Ok(self.statuses(Some(role)).remove(0));
                }
                self.ensure_asr_model(model);
                self.apply(Role::Asr, MachineInput::UserSwitchModel, None, false);
                self.refresh_asr(search);
            }
            (Role::Llm, BackendKind::Ollama) => {
                let endpoint = endpoint
                    .map(str::to_string)
                    .unwrap_or_else(|| self.lock().llm_endpoint.clone());
                let enabled = self.lock().llm_enabled;
                self.sync_llm(enabled, &endpoint, model);
            }
            (Role::Asr, BackendKind::LanServer) | (Role::Asr, BackendKind::CloudOpenai) => {
                let endpoint = endpoint.unwrap_or("");
                let has_token = self
                    .lock()
                    .asr_api_key
                    .as_deref()
                    .is_some_and(|key| !key.is_empty());
                let allow = self.lock().allow_cloud_audio_upload;
                if let Err(info) = validate_asr_choice(kind, endpoint, has_token, allow) {
                    return Err(BackendError::failed(info));
                }
                return Err(BackendError::failed(describe(
                    ErrorCode::SwitchFailed,
                    "",
                    "remote backends are activated from settings",
                )));
            }
            (Role::Asr, BackendKind::MlxSidecar) => {
                return Err(BackendError::failed(BackendErrorInfo {
                    code: ErrorCode::SwitchFailed,
                    message_zh: "请在模型与后端页启动本机 sglang-omni".into(),
                    detail: "local omni starts from the model page".into(),
                    actions: vec![crate::error::UserAction::OpenSettings],
                }));
            }
            _ => {
                return Err(BackendError::failed(describe(
                    ErrorCode::SwitchFailed,
                    "",
                    "backend is not available in B1",
                )));
            }
        }
        Ok(self.statuses(Some(role)).remove(0))
    }

    pub fn fetch_model(
        &self,
        model_id: &str,
        search: &ModelSearch,
        on_download: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<PathBuf, BackendError> {
        self.ensure_asr_model(model_id);
        let searched = search.candidates().len();
        let path = match ensure_model(model_id, search, |received, total| {
            on_download(received, total);
            self.note_download(received, total);
        }) {
            Ok(path) => path,
            Err(err) => {
                self.note_asr_error(&err, searched);
                return Err(err.into());
            }
        };
        self.bind_whisper_path(&path);
        self.note_download_verified_if_downloading();
        Ok(path)
    }

    fn bind_whisper_path(&self, path: &Path) {
        let (cell, live) = {
            let guard = self.lock();
            (guard.whisper_path.clone(), guard.dictation_live)
        };
        if let Some(cell) = cell {
            let mut slot = cell.lock().unwrap_or_else(|err| err.into_inner());
            let frozen = live && slot.as_ref().is_some_and(|current| current != path);
            if !frozen {
                *slot = Some(path.to_path_buf());
            }
        }
    }

    pub fn note_asr_success(&self) {
        {
            let mut guard = self.lock();
            guard.download_progress = None;
            guard.asr_machine.observe_success();
            guard.asr_error = None;
        }
        self.publish(Role::Asr, false);
    }

    /// Same samples and the same `AsrRequest` fields the engine already built.
    /// The whisper context stays resident inside the adapter and is reused.
    pub fn transcribe_capture(
        &self,
        audio: &AudioChunk,
        legacy: &smartvoice_asr::AsrRequest,
        model_id: &str,
        search: &ModelSearch,
        on_download: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<smartvoice_asr::Transcript, BackendError> {
        let model_id = self.batch_model_id(model_id);
        self.ensure_asr_model(&model_id);
        if self.lock().asr_machine.state == BackendState::IdleUnloaded {
            self.apply(Role::Asr, MachineInput::HotkeyOrPrewarm, None, false);
        }
        if self.lock().asr.resolves_models() {
            self.fetch_model(&model_id, search, on_download)?;
        }
        let design = AsrRequest::from_capture(audio, legacy);
        let asr = self.lock().asr.clone();
        let result = match block_on(asr.transcribe(design.for_capabilities(&asr.capabilities()))) {
            Ok(result) => result,
            Err(err) => {
                return Err(self.note_transcribe_error(err, search.candidates().len()));
            }
        };
        self.note_asr_success();
        Ok(to_transcript(result))
    }

    pub fn sync_llm(&self, enabled: bool, endpoint: &str, model: &str) {
        let changed = {
            let guard = self.lock();
            guard.llm_enabled != enabled
                || guard.llm_endpoint != endpoint
                || guard.llm_model != model
        };
        if !changed {
            return;
        }
        self.retarget_llm(enabled, endpoint, model);
        if enabled {
            let mut guard = self.lock();
            if guard.llm_machine.state == BackendState::Unconfigured {
                guard.llm_machine.enter_ready();
                guard.llm_error = None;
            }
        }
        self.publish(Role::Llm, false);
    }

    pub fn polish(&self, req: &PolishRequest) -> Result<PolishResponse, LlmError> {
        if !self.lock().llm_enabled {
            return Err(LlmError::NotConfigured);
        }
        let llm = self.lock().llm.clone();
        let chat = crate::types::ChatRequest {
            transcript: req.transcript.clone(),
            system_prompt: req.system_prompt.clone(),
            entity_cards: req.entity_cards.clone(),
            extra_context: req.extra_context.clone(),
        };
        match block_on(llm.chat(chat)) {
            Ok(result) => {
                self.note_llm_success();
                Ok(PolishResponse {
                    text: result.text,
                    model: result.model,
                })
            }
            Err(BackendError::Llm(err)) => {
                self.note_llm_failure(&err);
                Err(err)
            }
            Err(err) => {
                let wrapped = LlmError::Request(err.to_string());
                self.note_llm_failure(&wrapped);
                Err(wrapped)
            }
        }
    }

    /// Multi-turn chat helper used by selection rewrite, translation, and Ask Card.
    /// Uses the configured OpenAI-compatible LLM endpoint (local Ollama, LAN, or cloud).
    pub fn chat_assist(
        &self,
        messages: &[smartvoice_llm::ChatMessage],
    ) -> Result<PolishResponse, LlmError> {
        let cfg = {
            let guard = self.lock();
            if guard.llm_endpoint.trim().is_empty() || guard.llm_model.trim().is_empty() {
                return Err(LlmError::NotConfigured);
            }
            let timeout = guard.llm_timeout.max(Duration::from_secs(30));
            ClientConfig {
                endpoint: guard.llm_endpoint.clone(),
                model: guard.llm_model.clone(),
                api_key: guard.llm_api_key.clone(),
                timeout,
                temperature: guard.llm_temperature,
                name: match guard.llm_kind {
                    BackendKind::Ollama => "Ollama".into(),
                    BackendKind::LanServer => "局域网 LLM".into(),
                    BackendKind::CloudOpenai => "云端 LLM".into(),
                    _ => "LLM".into(),
                },
            }
        };
        let client =
            OpenAiCompatClient::new(cfg).map_err(|info| LlmError::Request(info.message_zh))?;
        match client.chat_messages(messages) {
            Ok(done) => {
                self.note_llm_success();
                Ok(PolishResponse {
                    text: done.text,
                    model: done.model,
                })
            }
            Err(err) => {
                let wrapped = LlmError::Request(err.info.message_zh);
                self.note_llm_failure(&wrapped);
                Err(wrapped)
            }
        }
    }

    fn prepare_llm(&self) -> Result<(), BackendError> {
        if !self.lock().llm_enabled {
            self.publish_llm_config();
            return Ok(());
        }
        let endpoint = self.lock().llm_endpoint.clone();
        {
            let mut guard = self.lock();
            guard.network_probes = guard.network_probes.saturating_add(1);
        }
        match OllamaLlm::probe_models(&endpoint, std::time::Duration::from_secs(2)) {
            Ok(()) => {
                self.note_llm_success();
                Ok(())
            }
            Err(detail) => {
                let info = describe(ErrorCode::Connect, "Ollama", &detail);
                self.apply(
                    Role::Llm,
                    MachineInput::HealthCheckFailed,
                    Some(info.clone()),
                    false,
                );
                Err(BackendError::failed(info))
            }
        }
    }

    fn publish_llm_config(&self) {
        {
            let mut guard = self.lock();
            if guard.llm_enabled {
                if guard.llm_machine.state == BackendState::Unconfigured {
                    guard.llm_machine.enter_ready();
                    guard.llm_error = None;
                }
            } else {
                guard.llm_machine.reset_unconfigured();
                guard.llm_error = None;
            }
        }
        self.publish(Role::Llm, false);
    }

    fn retarget_llm(&self, enabled: bool, endpoint: &str, model: &str) {
        let mut guard = self.lock();
        let changed = guard.llm_endpoint != endpoint || guard.llm_model != model;
        guard.llm_enabled = enabled;
        guard.llm_endpoint = endpoint.to_string();
        guard.llm_model = model.to_string();
        if changed {
            let timeout = guard.llm_timeout;
            let temperature = guard.llm_temperature;
            let key = guard.llm_api_key.clone();
            let kind = guard.llm_kind;
            guard.llm = Arc::new(OllamaLlm::with_settings(
                endpoint,
                model,
                timeout,
                temperature,
                key,
                kind,
            ));
        }
        if !enabled {
            guard.llm_machine.reset_unconfigured();
            guard.llm_error = None;
        }
    }

    /// Open a rolling draft stream. The manager lock is not held across decode.
    pub fn open_native_stream(
        &self,
        cfg: crate::stream::StreamConfig,
    ) -> Result<Box<dyn crate::stream::AsrStream>, BackendError> {
        let asr = self.lock().asr.clone();
        let mut cfg = cfg;
        let caps = asr.capabilities();
        if !caps.hotwords { cfg.hotwords.clear(); }
        if !caps.prompt { cfg.prompt_suffix.clear(); }
        asr.open_stream(cfg)
    }

    pub fn open_rolling(
        &self,
        path: &Path,
        model_name: &str,
        cfg: StreamConfig,
        share_resident: bool,
    ) -> Result<Box<dyn AsrStream>, BackendError> {
        let asr = self.lock().asr.clone();
        asr.open_stream_at(path, model_name, cfg, share_resident)
    }

    /// Ask an in-flight whisper decode to return. Does not take the manager lock
    /// across the wait, and does not take the whisper slot lock.
    pub fn cancel_asr(&self) {
        let asr = self.lock().asr.clone();
        asr.cancel_inference();
    }

    /// Replace a whisper context that is stuck inside `whisper_full`.
    /// The manager lock is not held across the swap.
    pub fn abandon_stuck_asr(&self) {
        let asr = {
            let mut guard = self.lock();
            guard.config_epoch = guard.config_epoch.wrapping_add(1);
            if guard.asr.resolves_models() {
                let fresh = WhisperInProc::new(&guard.asr_model);
                fresh.set_compute_gpu(self.final_gpu.load(Ordering::SeqCst));
                let cell = fresh.path_cell();
                if let Some(old) = &guard.whisper_path {
                    *cell.lock().unwrap_or_else(|err| err.into_inner()) =
                        old.lock().unwrap_or_else(|err| err.into_inner()).clone();
                }
                guard.whisper_path = Some(cell);
                std::mem::replace(&mut guard.asr, Arc::new(fresh))
            } else {
                guard.asr.clone()
            }
        };
        asr.retire();
    }

    pub fn local_capture_job(self: &Arc<Self>) -> Option<LocalCaptureJob> {
        let guard = self.lock();
        if guard.asr_kind.is_user_url() {
            return None;
        }
        Some(LocalCaptureJob {
            manager: Arc::clone(self),
            asr: Arc::clone(&guard.asr),
            path: guard.whisper_path.clone(),
            epoch: guard.config_epoch,
        })
    }

    pub fn capture_cleanup(self: &Arc<Self>) -> LocalCaptureJob {
        let guard = self.lock();
        LocalCaptureJob {
            manager: Arc::clone(self),
            asr: Arc::clone(&guard.asr),
            path: guard.whisper_path.clone(),
            epoch: guard.config_epoch,
        }
    }

    pub fn config_epoch(&self) -> u64 {
        self.lock().config_epoch
    }

    /// Final whisper context device. Does not hold the manager lock across unload.
    pub fn set_final_device(&self, gpu: bool) {
        self.final_gpu.store(gpu, Ordering::SeqCst);
        let asr = self.lock().asr.clone();
        asr.set_compute_gpu(gpu);
    }

    /// `cpu` or `gpu` from the last [`Self::set_final_device`]. Default is GPU
    /// until configure runs, matching a fresh whisper context.
    pub fn final_device_label(&self) -> &'static str {
        if self.final_gpu.load(Ordering::SeqCst) {
            "gpu"
        } else {
            "cpu"
        }
    }

    /// Draft whisper context device. Does not hold the manager lock across unload.
    pub fn set_draft_device(&self, gpu: bool) {
        let asr = self.lock().asr.clone();
        asr.set_draft_gpu(gpu);
    }

    pub fn arm_final_budget(&self, budget: std::time::Duration) {
        let asr = self.lock().asr.clone();
        asr.arm_final_budget(budget);
    }

    pub fn clear_final_budget(&self) {
        let asr = self.lock().asr.clone();
        asr.clear_final_budget();
    }

    pub fn asr_final_threads(&self) -> i32 {
        self.lock().asr.final_threads()
    }

    /// Hold or release the resident whisper context with the dictation press.
    pub fn set_dictation_live(&self, live: bool) {
        let asr = {
            let mut guard = self.lock();
            guard.dictation_live = live;
            guard.asr.clone()
        };
        asr.set_session_live(live);
        if live {
            return;
        }
        let pending = self.lock().pending_model.take();
        if let Some(model) = pending {
            self.ensure_asr_model(&model);
        }
    }

    /// Background load + 0.5 s silence when a real ggml file is already on disk.
    /// Files that are not ggml are ignored so dummy fixtures stay cheap.
    pub fn kick_asr_warmup(&self, search: &ModelSearch) {
        let (model, live, path_cell, asr, kind) = {
            let guard = self.lock();
            (
                guard.asr_model.clone(),
                guard.dictation_live,
                guard.whisper_path.clone(),
                Arc::clone(&guard.asr),
                guard.asr_kind,
            )
        };
        if kind != BackendKind::WhisperInproc && kind != BackendKind::MlxSidecar {
            return;
        }
        let Some(cell) = path_cell else {
            return;
        };
        let Some(path) = first_present_ggml(&model, search) else {
            return;
        };
        if !looks_like_whisper_model(&path) {
            return;
        }
        {
            let mut slot = cell.lock().unwrap_or_else(|err| err.into_inner());
            let frozen = live && slot.as_ref().is_some_and(|current| current != &path);
            if !frozen {
                *slot = Some(path);
            }
        }
        std::thread::Builder::new()
            .name("smartvoice-asr-warmup".into())
            .spawn(move || {
                let opts = PrepareOpts {
                    reason: PrepareReason::Launch,
                    warmup: true,
                };
                if let Err(err) = block_on(asr.prepare(opts)) {
                    eprintln!("smartvoice: asr warmup skipped ({err})");
                }
            })
            .ok();
    }

    /// Load the rolling draft model off the engine lock. The first partial
    /// must not be the call that runs `whisper_init`.
    pub fn kick_draft_warmup(&self, path: &Path) {
        if !looks_like_whisper_model(path) {
            return;
        }
        let asr = self.lock().asr.clone();
        let path = path.to_path_buf();
        std::thread::Builder::new()
            .name("smartvoice-draft-warmup".into())
            .spawn(move || asr.preload_draft(&path))
            .ok();
    }

    fn ensure_asr_model(&self, model_id: &str) {
        let defer = {
            let guard = self.lock();
            guard.dictation_live && guard.asr_model != model_id && guard.asr.resolves_models()
        };
        if defer {
            self.lock().pending_model = Some(model_id.to_string());
            return;
        }
        let replace = {
            let guard = self.lock();
            guard.asr_model != model_id && guard.asr.resolves_models()
        };
        if replace {
            let whisper = WhisperInProc::new(model_id);
            let path = whisper.path_cell();
            let mut guard = self.lock();
            guard.asr = Arc::new(whisper);
            guard.whisper_path = Some(path);
            guard.asr_model = model_id.to_string();
            return;
        }
        self.lock().asr_model = model_id.to_string();
    }

    pub(crate) fn note_download(&self, received: u64, total: Option<u64>) {
        {
            let mut guard = self.lock();
            guard.download_progress = total
                .filter(|total| *total > 0)
                .map(|total| (received as f32 / total as f32).clamp(0.0, 1.0));
            guard.asr_machine.transition(MachineInput::DownloadStarted);
            guard.asr_error = None;
        }
        self.publish(Role::Asr, true);
    }

    fn note_download_verified_if_downloading(&self) {
        if self.lock().asr_machine.state == BackendState::Downloading {
            self.apply(Role::Asr, MachineInput::DownloadVerified, None, false);
        }
    }

    fn note_asr_error(&self, err: &AsrError, searched: usize) {
        let info = info_for_asr(err, searched);
        let input = match err {
            AsrError::Paused => return,
            AsrError::NotConfigured => MachineInput::ClearConfig,
            AsrError::ModelMissing(_) => MachineInput::ModelMissing { searched },
            AsrError::HashMismatch(_, _, _) => MachineInput::DownloadFailed {
                code: ErrorCode::HashMismatch,
                detail: info.detail.clone(),
            },
            AsrError::Download(_) => MachineInput::DownloadFailed {
                code: ErrorCode::DownloadNetwork,
                detail: info.detail.clone(),
            },
            AsrError::Inference(_) => MachineInput::RequestFailed {
                code: info.code,
                detail: info.detail.clone(),
            },
        };
        self.apply(Role::Asr, input, Some(info), false);
    }

    fn note_transcribe_error(&self, err: BackendError, searched: usize) -> BackendError {
        match err {
            BackendError::Asr(asr) => {
                self.note_asr_error(&asr, searched);
                asr.into()
            }
            other => {
                let info = describe(ErrorCode::Timeout, "", &other.to_string());
                self.apply(
                    Role::Asr,
                    MachineInput::RequestFailed {
                        code: ErrorCode::Timeout,
                        detail: other.to_string(),
                    },
                    Some(info),
                    false,
                );
                other
            }
        }
    }

    fn note_llm_success(&self) {
        {
            let mut guard = self.lock();
            guard.llm_machine.observe_success();
            guard.llm_error = None;
        }
        self.publish(Role::Llm, false);
    }

    fn note_llm_failure(&self, err: &LlmError) {
        let info = BackendErrorInfo {
            code: ErrorCode::Timeout,
            message_zh: "润色请求失败，已保留原文".into(),
            detail: err.to_string(),
            actions: vec![
                crate::error::UserAction::Retry,
                crate::error::UserAction::OpenSettings,
            ],
        };
        self.apply(
            Role::Llm,
            MachineInput::RequestFailed {
                code: ErrorCode::Timeout,
                detail: err.to_string(),
            },
            Some(info),
            false,
        );
    }

    fn apply(
        &self,
        role: Role,
        input: MachineInput,
        info: Option<BackendErrorInfo>,
        progress_only: bool,
    ) {
        {
            let mut guard = self.lock();
            guard.machine_mut(role).transition(input);
            if role == Role::Asr && guard.asr_machine.state == BackendState::Unavailable {
                guard.asr_machine.transition(MachineInput::ConsiderFallback);
            }
            let after = guard.machine_mut(role).last_error;
            let searched = guard.machine_mut(role).searched_paths;
            let detail = guard.machine_mut(role).error_detail.clone();
            let slot = guard.error_slot(role);
            *slot = after.map(|code| match info {
                Some(info) if info.code == code => info,
                _ => {
                    let subject = if code == ErrorCode::ModelNotFound {
                        searched.to_string()
                    } else {
                        String::new()
                    };
                    describe(code, &subject, &detail)
                }
            });
        }
        self.publish(role, progress_only);
    }

    fn publish(&self, role: Role, progress_only: bool) {
        let pending = {
            let mut guard = self.lock();
            let emit = !progress_only || guard.throttle.allow(Instant::now());
            if emit {
                guard.seq = guard.seq.saturating_add(1);
            }
            let seq = if emit {
                guard.seq
            } else {
                guard.stored_seq(role).unwrap_or(guard.seq)
            };
            let mut status = guard.snapshot(role);
            status.seq = seq;
            status.updated_at = Utc::now();
            guard.store(role, status.clone());
            if emit {
                Some((guard.listener.clone(), status))
            } else {
                None
            }
        };
        if let Some((Some(listener), status)) = pending {
            listener(status);
        }
    }

    pub fn fallback_policy(&self) -> FallbackPolicy {
        self.lock().asr_machine.fallback_policy
    }

    pub fn wants_health_poll(&self) -> bool {
        let guard = self.lock();
        guard.asr_kind.is_user_url()
            && (guard.pending.len() > 0
                || matches!(
                    guard.asr_machine.state,
                    BackendState::Unavailable
                        | BackendState::AwaitingFallbackConfirm
                        | BackendState::DegradedLocal
                        | BackendState::Loading
                ))
    }

    pub fn apply_profile(
        &self,
        profile: &BackendProfile,
        search: &ModelSearch,
    ) -> Result<(), BackendError> {
        if let Err(info) = validate_asr_choice(
            profile.asr_kind,
            &profile.asr_endpoint,
            profile
                .asr_api_key
                .as_deref()
                .is_some_and(|key| !key.is_empty()),
            profile.allow_cloud_audio_upload,
        ) {
            return Err(BackendError::failed(info));
        }
        let remote = if profile.asr_kind.is_user_url() {
            Some(
                OpenAiCompatClient::new(ClientConfig {
                    endpoint: profile.asr_endpoint.clone(),
                    model: profile.asr_remote_model.clone(),
                    api_key: profile.asr_api_key.clone(),
                    timeout: Duration::from_secs(8),
                    temperature: 0.0,
                    name: profile.asr_kind.display_name().into(),
                })
                .map_err(BackendError::failed)?,
            )
        } else {
            None
        };
        let fallback: Arc<dyn AsrBackend> = if profile.asr_kind == BackendKind::SherpaOnnx {
            if !matches!(
                profile.asr_model.as_str(),
                smartvoice_asr::sherpa::SENSEVOICE | smartvoice_asr::sherpa::NEMOTRON
            ) {
                return Err(AsrError::ModelMissing(profile.asr_model.clone()).into());
            }
            self.lock().whisper_path = None;
            Arc::new(crate::sherpa::Sherpa::new(&profile.asr_model, search))
        } else if let Some(backend) = profile.fallback_backend.clone() {
            backend
        } else {
            let model = if profile.asr_kind == BackendKind::WhisperInproc {
                profile.asr_model.as_str()
            } else {
                profile.fallback_model.as_str()
            };
            // LocalCaptureJob writes the resolved ggml path into this cell.
            // A fresh WhisperInProc that keeps the previous cell never sees it.
            let whisper = WhisperInProc::new(model);
            let path = whisper.path_cell();
            self.lock().whisper_path = Some(path);
            Arc::new(whisper)
        };
        {
            let mut guard = self.lock();
            let kind_changed = guard.asr_kind != profile.asr_kind;
            guard.config_epoch = guard.config_epoch.wrapping_add(1);
            guard.asr = fallback;
            guard.asr_kind = profile.asr_kind;
            guard.asr_model = if matches!(
                profile.asr_kind,
                BackendKind::WhisperInproc | BackendKind::SherpaOnnx
            ) {
                profile.asr_model.clone()
            } else {
                profile.fallback_model.clone()
            };
            guard.asr_endpoint = profile.asr_endpoint.clone();
            guard.asr_remote_model = profile.asr_remote_model.clone();
            guard.asr_api_key = profile.asr_api_key.clone();
            guard.allow_cloud_audio_upload = profile.allow_cloud_audio_upload;
            guard.fallback_model = profile.fallback_model.clone();
            guard.pending = PendingQueue::new(
                profile.pending_dir.clone(),
                profile.pending_max_items.max(1),
            );
            guard.remote = remote;
            guard.probe_cache = ProbeCache::default();
            guard.asr_machine.origin = if profile.asr_kind.is_user_url() {
                ServiceOrigin::UserUrl
            } else {
                ServiceOrigin::InProc
            };
            guard.asr_machine.fallback_policy = profile.fallback_policy;
            guard.llm_enabled = profile.llm_enabled;
            guard.llm_kind = profile.llm_kind;
            guard.llm_endpoint = profile.llm_endpoint.clone();
            guard.llm_model = profile.llm_model.clone();
            guard.llm_api_key = profile.llm_api_key.clone();
            guard.llm_timeout = profile.llm_timeout;
            guard.llm_temperature = profile.llm_temperature;
            guard.llm = Arc::new(OllamaLlm::with_settings(
                &profile.llm_endpoint,
                &profile.llm_model,
                profile.llm_timeout,
                profile.llm_temperature,
                profile.llm_api_key.clone(),
                profile.llm_kind,
            ));
            if !profile.llm_enabled {
                guard.llm_machine.reset_unconfigured();
                guard.llm_error = None;
            } else if guard.llm_machine.state == BackendState::Unconfigured {
                guard.llm_machine.enter_ready();
                guard.llm_error = None;
            }
            if kind_changed {
                guard.asr_machine.transition(MachineInput::UserSwitchModel);
                guard.asr_error = None;
            }
        }
        self.publish(Role::Llm, false);
        if matches!(
            profile.asr_kind,
            BackendKind::WhisperInproc | BackendKind::MlxSidecar | BackendKind::SherpaOnnx
        ) {
            self.refresh_asr(search);
        } else {
            self.refresh_local_flag(search);
            self.prime_remote();
        }
        Ok(())
    }

    pub fn dictate(
        &self,
        audio: &AudioChunk,
        legacy: &smartvoice_asr::AsrRequest,
        model_id: &str,
        search: &ModelSearch,
        on_download: &mut dyn FnMut(u64, Option<u64>),
        history_id: &str,
    ) -> Result<DictateReport, BackendError> {
        if !self.lock().asr_kind.is_user_url() {
            return Ok(DictateReport::Paste {
                transcript: self.transcribe_capture(
                    audio,
                    legacy,
                    model_id,
                    search,
                    on_download,
                )?,
                recovered: Vec::new(),
            });
        }
        self.dictate_for(
            self.config_epoch(),
            audio,
            legacy,
            model_id,
            search,
            on_download,
            history_id,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn dictate_for(
        &self,
        epoch: u64,
        audio: &AudioChunk,
        legacy: &smartvoice_asr::AsrRequest,
        _model_id: &str,
        search: &ModelSearch,
        _on_download: &mut dyn FnMut(u64, Option<u64>),
        history_id: &str,
    ) -> Result<DictateReport, BackendError> {
        let (remote, cloud_blocked, mut cache) = {
            let guard = self.lock();
            if guard.config_epoch != epoch || !guard.asr_kind.is_user_url() {
                return Err(AsrError::Inference("识别超时".into()).into());
            }
            (
                guard.remote.clone(),
                guard.asr_kind == BackendKind::CloudOpenai && !guard.allow_cloud_audio_upload,
                guard.probe_cache.clone(),
            )
        };
        self.refresh_local_flag_for(search, epoch);
        if cloud_blocked {
            let info = describe(ErrorCode::CloudNotAllowed, "", "cloud upload is off");
            return self.hold_audio_for(epoch, audio, history_id, info);
        }
        let client = match remote {
            Some(client) => client,
            None => {
                let info = describe(ErrorCode::NotConfigured, "", "remote client is missing");
                return self.hold_audio_for(epoch, audio, history_id, info);
            }
        };
        let probe = cached_health(
            &mut cache,
            &client,
            Instant::now(),
            Duration::from_millis(800),
            true,
        );
        {
            let mut guard = self.lock();
            if guard.config_epoch != epoch {
                return Err(AsrError::Inference("识别超时".into()).into());
            }
            guard.probe_cache = cache;
        }
        if probe.ok && probe.state == BackendState::Ready {
            // Pending history belongs to the background poll, independent of
            // whether this recording finishes or is abandoned by its watchdog.
            if self.config_epoch() != epoch {
                return Err(AsrError::Inference("识别超时".into()).into());
            }
            match client.transcribe_pcm(
                &audio.pcm,
                audio.sample_rate_hz,
                &legacy.language_hint.clone().unwrap_or_else(|| "zh".into()),
                legacy.initial_prompt.as_deref(),
                &legacy.hotwords,
            ) {
                Ok(text) => {
                    {
                        let mut guard = self.lock();
                        if guard.config_epoch != epoch {
                            return Err(AsrError::Inference("识别超时".into()).into());
                        }
                        guard.asr_machine.observe_success();
                        guard.asr_error = None;
                    }
                    self.publish(Role::Asr, false);
                    return Ok(DictateReport::Paste {
                        transcript: smartvoice_asr::Transcript {
                            text: text.text,
                            detected_language: text.language,
                            segments: Vec::new(),
                        },
                        recovered: Vec::new(),
                    });
                }
                Err(err) => return self.hold_audio_for(epoch, audio, history_id, err.info),
            }
        }
        let info = probe.error.unwrap_or_else(|| {
            let guard = self.lock();
            connect_info(
                guard.asr_kind.display_name(),
                &guard.asr_endpoint,
                "health check failed",
            )
        });
        self.hold_audio_for(epoch, audio, history_id, info)
    }

    pub fn test_connection(
        &self,
        kind: BackendKind,
        endpoint: &str,
        api_key: Option<&str>,
        model: &str,
        allow_cloud: bool,
    ) -> TestReport {
        let key = api_key
            .filter(|key| !key.is_empty())
            .map(str::to_string)
            .or_else(|| self.lock().asr_api_key.clone());
        probe_remote(
            false,
            kind,
            endpoint,
            key.as_deref(),
            model,
            allow_cloud,
            Duration::from_secs(5),
        )
    }

    /// Saved-endpoint probe used by the models page. Caller supplies the secret.
    pub fn probe_saved(
        llm: bool,
        kind: BackendKind,
        endpoint: &str,
        api_key: Option<&str>,
        model: &str,
        allow_cloud: bool,
        timeout: Duration,
    ) -> TestReport {
        probe_remote(llm, kind, endpoint, api_key, model, allow_cloud, timeout)
    }
}

fn probe_remote(
    llm: bool,
    kind: BackendKind,
    endpoint: &str,
    api_key: Option<&str>,
    model: &str,
    allow_cloud: bool,
    timeout: Duration,
) -> TestReport {
    let has_token = api_key.is_some_and(|key| !key.is_empty());
    if !llm {
        if let Err(info) = validate_asr_choice(kind, endpoint, has_token, allow_cloud) {
            return failed_report(info);
        }
    }
    if matches!(kind, BackendKind::WhisperInproc | BackendKind::SherpaOnnx) {
        return TestReport {
            ok: true,
            steps: vec![TestStep {
                name: "本机模型".into(),
                ok: true,
                detail: model.to_string(),
            }],
            rtt_ms: 0,
            error: None,
        };
    }
    match OpenAiCompatClient::new(ClientConfig {
        endpoint: endpoint.to_string(),
        model: model.to_string(),
        api_key: api_key.filter(|key| !key.is_empty()).map(str::to_string),
        timeout,
        temperature: 0.0,
        name: if llm {
            "润色".into()
        } else {
            kind.display_name().into()
        },
    }) {
        Ok(client) => {
            if llm || kind == BackendKind::Ollama {
                client.test_llm(timeout)
            } else {
                client.test_asr(timeout)
            }
        }
        Err(info) => failed_report(info),
    }
}

impl BackendManager {
    pub fn test_llm_connection(
        &self,
        endpoint: &str,
        api_key: Option<&str>,
        model: &str,
    ) -> TestReport {
        let key = api_key
            .filter(|key| !key.is_empty())
            .map(str::to_string)
            .or_else(|| self.lock().llm_api_key.clone());
        let (timeout, temperature) = {
            let guard = self.lock();
            (guard.llm_timeout, guard.llm_temperature)
        };
        match OpenAiCompatClient::new(ClientConfig {
            endpoint: endpoint.to_string(),
            model: model.to_string(),
            api_key: key,
            timeout,
            temperature,
            name: "润色".into(),
        }) {
            Ok(client) => client.test_llm(timeout.max(Duration::from_secs(2))),
            Err(info) => failed_report(info),
        }
    }

    pub fn fallback_decide(
        &self,
        role: Role,
        decision: FallbackDecision,
        remember: bool,
        search: &ModelSearch,
    ) -> Result<FallbackEffects, BackendError> {
        if role != Role::Asr || decision == FallbackDecision::OpenSettings {
            let guard = self.lock();
            return Ok(FallbackEffects {
                report: FallbackDecideReport {
                    state: guard.asr_machine.state,
                    policy: guard.asr_machine.fallback_policy,
                    processed: 0,
                    notice: String::new(),
                },
                recovered: Vec::new(),
            });
        }
        {
            let mut guard = self.lock();
            decide(&mut guard.asr_machine, decision, remember);
        }
        self.publish(Role::Asr, false);
        let recovered = if decision == FallbackDecision::Local {
            self.transcribe_pending_locally(search)?
        } else {
            Vec::new()
        };
        let processed = recovered.len() as u32;
        let guard = self.lock();
        Ok(FallbackEffects {
            report: FallbackDecideReport {
                state: guard.asr_machine.state,
                policy: guard.asr_machine.fallback_policy,
                processed,
                notice: if decision == FallbackDecision::Local {
                    "已改用本地 whisper。结果在历史中，未自动粘贴。".into()
                } else {
                    "录音已保存，可稍后在历史中重新识别。".into()
                },
            },
            recovered,
        })
    }

    /// Background probe. Recovered rows are for history only; nothing is pasted.
    pub fn poll_remote(&self, search: &ModelSearch) -> Vec<RecoveredAudio> {
        if !self.wants_health_poll() {
            return Vec::new();
        }
        self.refresh_local_flag(search);
        let (client, epoch) = {
            let guard = self.lock();
            let Some(client) = guard.remote.clone() else {
                return Vec::new();
            };
            (client, guard.config_epoch)
        };
        let probe = client.health_timeout(Duration::from_millis(800));
        let ready = probe.ok && probe.state == BackendState::Ready;
        {
            let mut guard = self.lock();
            if guard.config_epoch != epoch {
                return Vec::new();
            }
            if ready {
                guard.probe_cache.put(Instant::now(), probe);
                guard.asr_machine.transition(MachineInput::PrimaryRecovered);
                guard.asr_error = None;
            } else if let Some(info) = probe.error {
                guard
                    .asr_machine
                    .transition(MachineInput::HealthCheckFailed);
                guard.asr_error = Some(info);
            }
        }
        self.publish(Role::Asr, false);
        if ready {
            return self.flush_remote_for(&client, epoch);
        }
        Vec::new()
    }

    fn prime_remote(&self) {
        let Some(client) = self.lock().remote.clone() else {
            return;
        };
        let probe = client.health_timeout(Duration::from_secs(2));
        {
            let mut guard = self.lock();
            guard.probe_cache.put(Instant::now(), probe.clone());
        }
        if probe.ok && probe.state == BackendState::Ready {
            self.note_asr_success();
            return;
        }
        let info = probe.error.unwrap_or_else(|| {
            let guard = self.lock();
            connect_info(
                guard.asr_kind.display_name(),
                &guard.asr_endpoint,
                "health check failed",
            )
        });
        self.apply(
            Role::Asr,
            MachineInput::RemoteUnreachable {
                code: info.code,
                detail: info.detail.clone(),
            },
            Some(info),
            false,
        );
    }

    fn refresh_local_flag(&self, search: &ModelSearch) {
        self.refresh_local_flag_for(search, self.config_epoch());
    }

    fn refresh_local_flag_for(&self, search: &ModelSearch, epoch: u64) {
        let (model, resolves_models) = {
            let guard = self.lock();
            if guard.config_epoch != epoch {
                return;
            }
            (guard.fallback_model.clone(), guard.asr.resolves_models())
        };
        let present = ggml_present(&model, search) || !resolves_models;
        let mut guard = self.lock();
        if guard.config_epoch == epoch {
            guard.asr_machine.local_whisper_available = present;
        }
    }

    fn hold_audio_for(
        &self,
        epoch: u64,
        audio: &AudioChunk,
        history_id: &str,
        info: BackendErrorInfo,
    ) -> Result<DictateReport, BackendError> {
        let fallback;
        let outcome = {
            let mut guard = self.lock();
            if guard.config_epoch != epoch {
                return Err(AsrError::Inference("识别超时".into()).into());
            }
            fallback = guard.asr.clone();
            let inner = &mut *guard;
            let outcome = note_unreachable(
                &mut inner.asr_machine,
                &mut inner.pending,
                audio,
                history_id,
                info.clone(),
            );
            guard.asr_error = Some(if guard.asr_machine.last_error == Some(info.code) {
                info.clone()
            } else {
                describe(
                    guard.asr_machine.last_error.unwrap_or(ErrorCode::Connect),
                    "",
                    &info.detail,
                )
            });
            outcome
        };
        self.publish(Role::Asr, false);
        if outcome.state == BackendState::DegradedLocal {
            let request = smartvoice_asr::AsrRequest {
                language_hint: Some("zh".into()),
                ..Default::default()
            };
            if let Ok(transcript) =
                block_on(fallback.transcribe(AsrRequest::from_capture(audio, &request).for_capabilities(&fallback.capabilities())))
                    .map(to_transcript)
            {
                let path = outcome.push.item.path.clone();
                let model = {
                    let mut guard = self.lock();
                    if guard.config_epoch != epoch {
                        return Err(AsrError::Inference("识别超时".into()).into());
                    }
                    guard.pending.take_history(history_id);
                    guard.fallback_model.clone()
                };
                return Ok(DictateReport::Saved {
                    transcript: transcript.text.clone(),
                    refined: transcript.text,
                    audio_path: Some(path),
                    model,
                    notice: format!("已改用本地 whisper。{}", outcome.notice),
                    dropped_history_ids: outcome.push.dropped_history_ids,
                });
            }
        }
        Ok(DictateReport::Saved {
            transcript: String::new(),
            refined: outcome.notice.clone(),
            audio_path: Some(outcome.push.item.path),
            model: "pending".into(),
            notice: outcome.notice,
            dropped_history_ids: outcome.push.dropped_history_ids,
        })
    }

    fn transcribe_local(
        &self,
        audio: &AudioChunk,
    ) -> Result<smartvoice_asr::Transcript, BackendError> {
        let asr = self.lock().asr.clone();
        let legacy = smartvoice_asr::AsrRequest {
            language_hint: Some("zh".into()),
            hotwords: Vec::new(),
            initial_prompt: None,
        };
        let design = AsrRequest::from_capture(audio, &legacy);
        block_on(asr.transcribe(design.for_capabilities(&asr.capabilities()))).map(to_transcript)
    }

    fn transcribe_pending_locally(
        &self,
        search: &ModelSearch,
    ) -> Result<Vec<RecoveredAudio>, BackendError> {
        self.refresh_local_flag(search);
        let items = self.lock().pending.drain();
        let model = self.lock().fallback_model.clone();
        let mut recovered = Vec::new();
        for item in items {
            let audio = match smartvoice_audio::load_wav(&item.path) {
                Ok(audio) => audio,
                Err(err) => {
                    self.lock().pending.requeue(item);
                    return Err(BackendError::failed(describe(
                        ErrorCode::BadResponse,
                        "",
                        &err.to_string(),
                    )));
                }
            };
            match self.transcribe_local(&audio) {
                Ok(transcript) => recovered.push(RecoveredAudio {
                    history_id: item.history_id,
                    transcript: transcript.text,
                    model: model.clone(),
                    notice: "已改用本地 whisper。结果在历史中，未自动粘贴。".into(),
                }),
                Err(err) => {
                    self.lock().pending.requeue(item);
                    return Err(err);
                }
            }
        }
        Ok(recovered)
    }

    fn flush_remote_for(&self, client: &OpenAiCompatClient, epoch: u64) -> Vec<RecoveredAudio> {
        let items = {
            let mut guard = self.lock();
            if guard.config_epoch != epoch {
                return Vec::new();
            }
            guard.pending.drain()
        };
        let mut recovered = Vec::new();
        for item in items {
            if self.lock().config_epoch != epoch {
                self.lock().pending.requeue(item);
                continue;
            }
            let Ok(audio) = smartvoice_audio::load_wav(&item.path) else {
                self.lock().pending.requeue(item);
                continue;
            };
            match client.transcribe_pcm(&audio.pcm, audio.sample_rate_hz, "zh", None, &[]) {
                Ok(text) => recovered.push(RecoveredAudio {
                    history_id: item.history_id,
                    transcript: text.text,
                    model: client.model().to_string(),
                    notice: "已重新连接。这段录音在历史中，未自动粘贴。".into(),
                }),
                Err(_) => self.lock().pending.requeue(item),
            }
        }
        recovered
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|err| err.into_inner())
    }
}

fn failed_report(info: BackendErrorInfo) -> TestReport {
    TestReport {
        ok: false,
        steps: vec![TestStep {
            name: "连通".into(),
            ok: false,
            detail: info.message_zh.clone(),
        }],
        rtt_ms: 0,
        error: Some(info),
    }
}

fn to_transcript(result: AsrResult) -> smartvoice_asr::Transcript {
    smartvoice_asr::Transcript {
        text: result.text,
        detected_language: result.detected_language,
        segments: result
            .segments
            .into_iter()
            .map(|segment| smartvoice_asr::TranscriptSegment {
                text: segment.text,
                stable: segment.stable,
                start_ms: segment.start_ms,
                end_ms: segment.end_ms,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::{AsrBackend, AsrCaps, BackendHealth, LlmBackend, PrepareOpts};
    use crate::types::{ChatRequest, ChatResult};
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
    use std::sync::mpsc;

    #[test]
    fn bind_whisper_path_returns_without_relocking_manager() {
        let manager = Arc::new(BackendManager::from_settings("whisper-base", false, "", ""));
        let worker = Arc::clone(&manager);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            worker.bind_whisper_path(Path::new("first.bin"));
            tx.send(worker.statuses(None)).ok();
        });
        assert!(
            rx.recv_timeout(Duration::from_millis(500)).is_ok(),
            "model binding blocked the manager"
        );
        let cell = manager.lock().whisper_path.clone().unwrap();
        manager.set_dictation_live(true);
        manager.bind_whisper_path(Path::new("first.bin"));
        manager.bind_whisper_path(Path::new("second.bin"));
        assert_eq!(
            cell.lock().unwrap().as_deref(),
            Some(Path::new("first.bin"))
        );
        manager.set_dictation_live(false);
        manager.bind_whisper_path(Path::new("second.bin"));
        assert_eq!(
            cell.lock().unwrap().as_deref(),
            Some(Path::new("second.bin"))
        );
    }

    #[test]
    fn abandoned_job_cannot_select_the_replacement_adapter() {
        let manager = Arc::new(BackendManager::from_settings("whisper-base", false, "", ""));
        let old_job = manager.local_capture_job().unwrap();
        manager.abandon_stuck_asr();
        let new_job = manager.local_capture_job().unwrap();
        assert!(!Arc::ptr_eq(&old_job.asr, &new_job.asr));
        let result = old_job.execute(
            &AudioChunk {
                sample_rate_hz: 16_000,
                channels: 1,
                pcm: vec![0; 160],
            },
            &smartvoice_asr::AsrRequest::default(),
            "missing-model",
            &empty_search(&std::env::temp_dir().join("smartvoice-abandoned-job")),
            &mut |_, _| panic!("an abandoned job must not download"),
        );
        assert!(result.unwrap_err().to_string().contains("识别超时"));
        assert!(Arc::ptr_eq(&manager.lock().asr, &new_job.asr));
        assert!(new_job.path.unwrap().lock().unwrap().is_none());
    }

    #[test]
    fn expired_cleanup_cannot_end_a_new_session_on_the_same_adapter() {
        let manager = Arc::new(BackendManager::from_parts(
            Arc::new(MockAsr::new("unused")),
            Arc::new(MockLlm::new()),
            BackendConfig::default(),
        ));
        let old = manager.capture_cleanup();
        manager.abandon_stuck_asr();
        manager.set_dictation_live(true);
        old.finish_backend();
        assert!(manager.lock().dictation_live);
        assert!(old
            .execute(
                &audio(),
                &legacy(),
                "whisper-base",
                &empty_search(&scratch()),
                &mut |_, _| {}
            )
            .is_err());
    }

    #[test]
    fn remote_job_cannot_enter_a_local_backend() {
        let manager = BackendManager::from_parts(
            Arc::new(MockAsr::new("new session")),
            Arc::new(MockLlm::new()),
            BackendConfig::default(),
        );
        assert!(manager
            .dictate_for(
                manager.config_epoch(),
                &audio(),
                &legacy(),
                "whisper-base",
                &empty_search(&scratch()),
                &mut |_, _| {},
                "old"
            )
            .is_err());
    }

    #[test]
    fn ready_remote_with_pending_audio_still_requests_background_recovery() {
        let manager = BackendManager::from_settings("whisper-base", false, "", "");
        let root = scratch();
        {
            let mut guard = manager.lock();
            guard.asr_kind = BackendKind::LanServer;
            guard.asr_machine.enter_ready();
            guard.pending = PendingQueue::new(&root, 20);
            guard.pending.push(&audio(), "history", ErrorCode::Timeout);
        }
        assert!(manager.wants_health_poll());
        let _ = std::fs::remove_dir_all(root);
    }

    struct MockAsr {
        id: crate::types::BackendId,
        text: String,
        fail: AtomicBool,
        calls: AtomicU32,
        last_language: Mutex<String>,
        last_prompt: Mutex<Option<String>>,
        last_hotwords: Mutex<Vec<String>>,
        last_samples: AtomicU32,
    }

    impl MockAsr {
        fn new(text: &str) -> Self {
            Self {
                id: crate::types::BackendId::new(BackendKind::WhisperInproc, "mock"),
                text: text.into(),
                fail: AtomicBool::new(false),
                calls: AtomicU32::new(0),
                last_language: Mutex::new(String::new()),
                last_prompt: Mutex::new(None),
                last_hotwords: Mutex::new(Vec::new()),
                last_samples: AtomicU32::new(0),
            }
        }
    }

    #[async_trait]
    impl AsrBackend for MockAsr {
        fn id(&self) -> &crate::types::BackendId {
            &self.id
        }
        fn kind(&self) -> BackendKind {
            BackendKind::WhisperInproc
        }
        fn capabilities(&self) -> AsrCaps {
            crate::whisper::whisper_caps()
        }
        async fn health(&self) -> BackendHealth {
            BackendHealth {
                state: BackendState::Ready,
                progress: None,
                eta_ms: None,
                error: None,
            }
        }
        async fn prepare(&self, _opts: PrepareOpts) -> Result<(), BackendError> {
            Ok(())
        }
        async fn transcribe(&self, req: AsrRequest) -> Result<AsrResult, BackendError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.last_samples
                .store(req.pcm_i16.len() as u32, Ordering::SeqCst);
            *self.last_language.lock().unwrap() = req.language.clone();
            *self.last_prompt.lock().unwrap() = req.initial_prompt.clone();
            *self.last_hotwords.lock().unwrap() = req.hotwords.clone();
            if self.fail.load(Ordering::SeqCst) {
                return Err(AsrError::Inference("mock".into()).into());
            }
            Ok(AsrResult {
                text: self.text.clone(),
                segments: vec![],
                backend_id: self.id.as_str().to_string(),
                used_fallback: false,
                timings: crate::types::Timings::default(),
                detected_language: Some(req.language),
            })
        }
        async fn unload(&self) -> Result<(), BackendError> {
            Ok(())
        }
    }

    struct MockLlm {
        id: crate::types::BackendId,
        fail: AtomicBool,
        calls: AtomicU32,
    }

    impl MockLlm {
        fn new() -> Self {
            Self {
                id: crate::types::BackendId::new(BackendKind::Ollama, "mock"),
                fail: AtomicBool::new(false),
                calls: AtomicU32::new(0),
            }
        }
    }

    #[async_trait]
    impl LlmBackend for MockLlm {
        fn id(&self) -> &crate::types::BackendId {
            &self.id
        }
        fn kind(&self) -> BackendKind {
            BackendKind::Ollama
        }
        async fn health(&self) -> BackendHealth {
            BackendHealth {
                state: BackendState::Ready,
                progress: None,
                eta_ms: None,
                error: None,
            }
        }
        async fn prepare(&self, _opts: PrepareOpts) -> Result<(), BackendError> {
            Ok(())
        }
        async fn chat(&self, req: ChatRequest) -> Result<ChatResult, BackendError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail.load(Ordering::SeqCst) {
                return Err(LlmError::Request("down".into()).into());
            }
            Ok(ChatResult {
                text: req.transcript,
                model: "mock".into(),
            })
        }
        async fn unload(&self) -> Result<(), BackendError> {
            Ok(())
        }
    }

    fn audio() -> AudioChunk {
        AudioChunk {
            sample_rate_hz: 16_000,
            channels: 1,
            pcm: vec![0, 1, 2, 3],
        }
    }

    fn legacy() -> smartvoice_asr::AsrRequest {
        smartvoice_asr::AsrRequest {
            language_hint: Some("zh".into()),
            hotwords: vec!["通富微电".into()],
            initial_prompt: Some("以下是简体中文的句子。".into()),
        }
    }

    fn empty_search(root: &std::path::Path) -> ModelSearch {
        ModelSearch {
            env_dir: None,
            settings_dir: None,
            platform_dir: root.join("platform"),
            xdg_dir: root.join("xdg"),
        }
    }

    fn scratch() -> std::path::PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "smartvoice-bm-{}-{}-{}",
            std::process::id(),
            n,
            Instant::now().elapsed().as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn mock_transcribe_keeps_prompt_hotwords_and_samples() {
        let mock = Arc::new(MockAsr::new("你好"));
        let asr: Arc<dyn AsrBackend> = mock.clone();
        let mgr =
            BackendManager::from_parts(asr, Arc::new(MockLlm::new()), BackendConfig::default());
        let root = scratch();
        let transcript = mgr
            .transcribe_capture(
                &audio(),
                &legacy(),
                "whisper-base",
                &empty_search(&root),
                &mut |_, _| {},
            )
            .unwrap();
        assert_eq!(transcript.text, "你好");
        assert_eq!(transcript.detected_language.as_deref(), Some("zh"));
        assert_eq!(mock.last_language.lock().unwrap().as_str(), "zh");
        assert_eq!(
            mock.last_prompt.lock().unwrap().as_deref(),
            Some("以下是简体中文的句子。")
        );
        assert_eq!(mock.last_hotwords.lock().unwrap().as_slice(), ["通富微电"]);
        assert_eq!(mock.last_samples.load(Ordering::SeqCst), 4);
        let status = mgr.statuses(Some(Role::Asr)).remove(0);
        assert_eq!(status.state, BackendState::Ready);
        assert!(!status.fallback_active);
        assert_eq!(mgr.network_probes(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn failures_do_not_stop_later_transcribe_calls() {
        let mock = Arc::new(MockAsr::new("你好"));
        let asr: Arc<dyn AsrBackend> = mock.clone();
        let mgr =
            BackendManager::from_parts(asr, Arc::new(MockLlm::new()), BackendConfig::default());
        let root = scratch();
        let search = empty_search(&root);
        mgr.transcribe_capture(&audio(), &legacy(), "whisper-base", &search, &mut |_, _| {})
            .unwrap();
        mock.fail.store(true, Ordering::SeqCst);
        assert!(mgr
            .transcribe_capture(&audio(), &legacy(), "whisper-base", &search, &mut |_, _| {})
            .is_err());
        assert_eq!(
            mgr.statuses(Some(Role::Asr))[0].state,
            BackendState::Ready,
            "one failure stays ready"
        );
        assert!(mgr
            .transcribe_capture(&audio(), &legacy(), "whisper-base", &search, &mut |_, _| {})
            .is_err());
        assert_eq!(
            mgr.statuses(Some(Role::Asr))[0].state,
            BackendState::Unavailable
        );
        assert!(mgr
            .transcribe_capture(&audio(), &legacy(), "whisper-base", &search, &mut |_, _| {})
            .is_err());
        assert_eq!(mock.calls.load(Ordering::SeqCst), 4);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unload_then_transcribe_still_runs() {
        let mock = Arc::new(MockAsr::new("再次"));
        let asr: Arc<dyn AsrBackend> = mock.clone();
        let mgr =
            BackendManager::from_parts(asr, Arc::new(MockLlm::new()), BackendConfig::default());
        let root = scratch();
        let search = empty_search(&root);
        mgr.transcribe_capture(&audio(), &legacy(), "whisper-base", &search, &mut |_, _| {})
            .unwrap();
        mgr.unload(Role::Asr).unwrap();
        assert_eq!(
            mgr.statuses(Some(Role::Asr))[0].state,
            BackendState::IdleUnloaded
        );
        let text = mgr
            .transcribe_capture(&audio(), &legacy(), "whisper-base", &search, &mut |_, _| {})
            .unwrap();
        assert_eq!(text.text, "再次");
        assert_eq!(mgr.statuses(Some(Role::Asr))[0].state, BackendState::Ready);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn disabled_polish_does_not_call_the_llm_or_the_network() {
        let llm = Arc::new(MockLlm::new());
        let mgr = BackendManager::from_parts(
            Arc::new(MockAsr::new("x")),
            llm.clone(),
            BackendConfig::default(),
        );
        let err = mgr
            .polish(&PolishRequest {
                transcript: "你好".into(),
                entity_cards: vec![],
                system_prompt: "只输出文本".into(),
                extra_context: None,
            })
            .unwrap_err();
        assert!(matches!(err, LlmError::NotConfigured));
        assert_eq!(llm.calls.load(Ordering::SeqCst), 0);
        let root = scratch();
        mgr.prepare(Role::Llm, &empty_search(&root)).unwrap();
        assert_eq!(mgr.network_probes(), 0);
        let llm_status = mgr.statuses(Some(Role::Llm)).remove(0);
        assert_eq!(llm_status.state, BackendState::Unconfigured);
        assert_eq!(llm_status.kind, BackendKind::Ollama);
        assert!(llm_status.error.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn polish_failure_keeps_trying_and_second_strike_marks_unavailable() {
        let llm = Arc::new(MockLlm::new());
        let config = BackendConfig {
            llm_enabled: true,
            ..BackendConfig::default()
        };
        let mgr = BackendManager::from_parts(Arc::new(MockAsr::new("x")), llm.clone(), config);
        llm.fail.store(true, Ordering::SeqCst);
        let req = PolishRequest {
            transcript: "你好".into(),
            entity_cards: vec![],
            system_prompt: "只输出文本".into(),
            extra_context: None,
        };
        assert!(mgr.polish(&req).is_err());
        assert_eq!(mgr.statuses(Some(Role::Llm))[0].state, BackendState::Ready);
        assert!(mgr.polish(&req).is_err());
        assert_eq!(
            mgr.statuses(Some(Role::Llm))[0].state,
            BackendState::Unavailable
        );
        assert_eq!(
            mgr.statuses(Some(Role::Llm))[0]
                .error
                .as_ref()
                .unwrap()
                .message_zh,
            "润色请求失败，已保留原文"
        );
        assert!(mgr.polish(&req).is_err());
        assert_eq!(llm.calls.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn switch_rejects_other_kinds_without_replacing_whisper() {
        let root = scratch();
        let search = empty_search(&root);
        let mgr = BackendManager::from_settings(
            "whisper-base",
            false,
            "http://127.0.0.1:11434/v1",
            "qwen2.5:3b",
        );
        let err = mgr
            .switch(
                Role::Asr,
                BackendKind::CloudOpenai,
                "whisper-1",
                Some("https://api.openai.com/v1"),
                &search,
            )
            .unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::CloudNotAllowed));
        assert_eq!(mgr.asr_model(), "whisper-base");

        let err = mgr
            .switch(
                Role::Asr,
                BackendKind::MlxSidecar,
                "qwen3-asr-0.6b",
                None,
                &search,
            )
            .unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::SwitchFailed));
        assert_eq!(err.to_string(), "请在模型与后端页启动本机 sglang-omni");
        assert_eq!(mgr.asr_model(), "whisper-base");

        let err = mgr
            .switch(
                Role::Asr,
                BackendKind::LanServer,
                "qwen",
                Some("http://192.168.1.50:30000/v1"),
                &search,
            )
            .unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::LanTokenRequired));
        assert_eq!(err.to_string(), "局域网服务需要设置访问 token");
        assert_eq!(mgr.asr_model(), "whisper-base");

        let status = mgr
            .switch(
                Role::Asr,
                BackendKind::WhisperInproc,
                "whisper-small",
                None,
                &search,
            )
            .unwrap();
        assert_eq!(mgr.asr_model(), "whisper-small");
        assert_eq!(status.model.as_deref(), Some("whisper-small"));
        assert_eq!(status.kind, BackendKind::WhisperInproc);
        assert_eq!(status.state, BackendState::Unconfigured);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn model_switch_waits_until_dictation_ends() {
        let root = scratch();
        let search = empty_search(&root);
        let mgr = BackendManager::from_settings(
            "whisper-base",
            false,
            "http://127.0.0.1:11434/v1",
            "qwen2.5:3b",
        );
        mgr.set_dictation_live(true);
        let status = mgr
            .switch(
                Role::Asr,
                BackendKind::WhisperInproc,
                "whisper-small",
                None,
                &search,
            )
            .unwrap();
        assert_eq!(mgr.asr_model(), "whisper-base");
        assert_eq!(status.model.as_deref(), Some("whisper-base"));
        mgr.set_dictation_live(false);
        assert_eq!(mgr.asr_model(), "whisper-small");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prepare_sees_a_local_file_and_does_not_probe_the_network() {
        let root = scratch();
        let search = empty_search(&root);
        let folder = search.platform_dir.join("whisper-base");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("ggml-base.bin"), b"not-a-real-model").unwrap();
        std::fs::write(search.platform_dir.join("ggml-base.bin"), b"loose").unwrap();
        let mgr = BackendManager::from_settings(
            "whisper-base",
            false,
            "http://127.0.0.1:1/v1",
            "qwen2.5:3b",
        );
        mgr.prepare(Role::Asr, &search).unwrap();
        assert_eq!(mgr.statuses(Some(Role::Asr))[0].state, BackendState::Ready);
        assert_eq!(mgr.network_probes(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn status_seq_is_monotonic_and_progress_is_throttled() {
        let (tx, rx) = mpsc::channel();
        let mgr = BackendManager::from_settings(
            "whisper-base",
            false,
            "http://127.0.0.1:11434/v1",
            "qwen2.5:3b",
        );
        mgr.set_listener(Arc::new(move |status| {
            let _ = tx.send(status);
        }));
        let root = scratch();
        mgr.refresh_initial(&empty_search(&root));
        for step in 1..9 {
            mgr.note_download(step, Some(8));
        }
        let events: Vec<_> = rx.try_iter().collect();
        let seqs: Vec<_> = events.iter().map(|event| event.seq).collect();
        assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]));
        let progress_events = events
            .iter()
            .filter(|event| event.state == BackendState::Downloading)
            .count();
        assert_eq!(progress_events, 1);
        assert_eq!(
            mgr.statuses(Some(Role::Asr))[0].state,
            BackendState::Downloading
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mlx_batch_pass_stays_on_the_whisper_fallback() {
        let manager = BackendManager::from_settings("whisper-base", false, "", "");
        let root = scratch();
        let profile = BackendProfile {
            asr_kind: BackendKind::MlxSidecar,
            asr_model: "qwen3-asr-0.6b".into(),
            asr_endpoint: String::new(),
            asr_remote_model: String::new(),
            asr_api_key: None,
            allow_cloud_audio_upload: false,
            fallback_policy: FallbackPolicy::Ask,
            fallback_model: "whisper-base".into(),
            pending_max_items: 4,
            pending_dir: root.join("pending"),
            llm_enabled: false,
            llm_kind: BackendKind::Ollama,
            llm_endpoint: "http://127.0.0.1:11434/v1".into(),
            llm_model: "qwen2.5:3b".into(),
            llm_api_key: None,
            llm_timeout: Duration::from_secs(3),
            llm_temperature: 0.2,
            fallback_backend: None,
        };
        manager
            .apply_profile(&profile, &empty_search(&root))
            .unwrap();
        assert_eq!(manager.asr_kind(), BackendKind::MlxSidecar);
        assert_eq!(manager.batch_model_id("qwen3-asr-0.6b"), "whisper-base");
        assert!(!manager.omni_native_ready());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mlx_profile_keeps_whisper_dictation_on_the_new_path_cell() {
        let manager = Arc::new(BackendManager::from_settings("whisper-base", false, "", ""));
        let root = scratch();
        let search = ModelSearch {
            env_dir: None,
            settings_dir: Some(root.clone()),
            platform_dir: root.join("platform"),
            xdg_dir: root.join("xdg"),
        };
        let dir = root.join("whisper-base");
        std::fs::create_dir_all(&dir).unwrap();
        let model = dir.join("ggml-base.bin");
        std::fs::write(&model, b"not-a-real-model").unwrap();
        let profile = BackendProfile {
            asr_kind: BackendKind::MlxSidecar,
            asr_model: "qwen3-asr-0.6b".into(),
            asr_endpoint: String::new(),
            asr_remote_model: String::new(),
            asr_api_key: None,
            allow_cloud_audio_upload: false,
            fallback_policy: FallbackPolicy::Ask,
            fallback_model: "whisper-base".into(),
            pending_max_items: 4,
            pending_dir: root.join("pending"),
            llm_enabled: false,
            llm_kind: BackendKind::Ollama,
            llm_endpoint: "http://127.0.0.1:11434/v1".into(),
            llm_model: "qwen2.5:3b".into(),
            llm_api_key: None,
            llm_timeout: Duration::from_secs(3),
            llm_temperature: 0.2,
            fallback_backend: None,
        };
        manager.apply_profile(&profile, &search).unwrap();
        let asr = manager.lock().asr.clone();
        let before = crate::runtime::block_on(asr.health());
        assert_eq!(before.state, BackendState::Unconfigured);
        let job = manager.local_capture_job().unwrap();
        let cell = job.path.expect("mlx fallback still dictation via whisper");
        *cell.lock().unwrap_or_else(|err| err.into_inner()) = Some(model);
        let after = crate::runtime::block_on(asr.health());
        assert_eq!(
            after.state,
            BackendState::Ready,
            "fallback whisper must read the path LocalCaptureJob writes"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
