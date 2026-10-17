//! Routes dictate calls to the active ASR and polish adapters and publishes status.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use chrono::Utc;
use smartvoice_asr::{ensure_model, AsrError, ModelSearch};
use smartvoice_audio::AudioChunk;
use smartvoice_llm::{LlmError, PolishRequest, PolishResponse};

use crate::error::{describe, info_for_asr, BackendError, BackendErrorInfo, ErrorCode};
use crate::health::ProgressThrottle;
use crate::ollama::OllamaLlm;
use crate::runtime::block_on;
use crate::state::{Machine, MachineInput, ServiceOrigin};
use crate::traits::AsrBackend;
use crate::types::{AsrRequest, AsrResult, BackendKind, BackendState, BackendStatus, Role};
use crate::whisper::{ggml_present, WhisperInProc};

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
            Role::Asr => (
                &self.asr_machine,
                self.asr.id().as_str().to_string(),
                self.asr.kind(),
                self.asr_model.clone(),
                self.asr_error.clone(),
                if self.asr_machine.state == BackendState::Downloading {
                    self.download_progress
                } else {
                    None
                },
            ),
            Role::Llm => (
                &self.llm_machine,
                self.llm.id().as_str().to_string(),
                self.llm.kind(),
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
                asr_model: selected.asr_model,
                llm_enabled,
                llm_endpoint: selected.llm_endpoint,
                llm_model: selected.llm_model,
                download_progress: None,
                seq: 0,
                throttle: ProgressThrottle::default(),
                listener: None,
                network_probes: 0,
            }),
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
                asr_model: config.asr_model,
                llm_enabled: config.llm_enabled,
                llm_endpoint: config.llm_endpoint,
                llm_model: config.llm_model,
                download_progress: None,
                seq: 0,
                throttle: ProgressThrottle::default(),
                listener: None,
                network_probes: 0,
            }),
        }
    }

    pub fn set_listener(&self, listener: StatusListener) {
        self.lock().listener = Some(listener);
    }

    pub fn asr_model(&self) -> String {
        self.lock().asr_model.clone()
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
        self.refresh_asr(search);
        self.publish_llm_config();
    }

    pub fn refresh_asr(&self, search: &ModelSearch) {
        let model = self.lock().asr_model.clone();
        if model.trim().is_empty() {
            self.apply(Role::Asr, MachineInput::ClearConfig, None, false);
            return;
        }
        if ggml_present(&model, search) {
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
            (_, BackendKind::CloudOpenai) => {
                return Err(BackendError::failed(describe(
                    ErrorCode::CloudNotAllowed,
                    "",
                    "cloud upload stays off until a later milestone",
                )));
            }
            (Role::Asr, BackendKind::MlxSidecar) => {
                let code = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                    ErrorCode::SwitchFailed
                } else {
                    ErrorCode::UnsupportedPlatform
                };
                return Err(BackendError::failed(describe(
                    code,
                    "",
                    "MLX sidecar is packaged in a later milestone",
                )));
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
        if let Some(cell) = self.lock().whisper_path.clone() {
            *cell.lock().unwrap_or_else(|err| err.into_inner()) = Some(path.clone());
        }
        self.note_download_verified_if_downloading();
        Ok(path)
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
    /// Whisper context is still opened inside the adapter, on this thread.
    pub fn transcribe_capture(
        &self,
        audio: &AudioChunk,
        legacy: &smartvoice_asr::AsrRequest,
        model_id: &str,
        search: &ModelSearch,
        on_download: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<smartvoice_asr::Transcript, BackendError> {
        self.ensure_asr_model(model_id);
        if self.lock().asr_machine.state == BackendState::IdleUnloaded {
            self.apply(Role::Asr, MachineInput::HotkeyOrPrewarm, None, false);
        }
        if self.lock().asr.resolves_models() {
            self.fetch_model(model_id, search, on_download)?;
        }
        let design = AsrRequest::from_capture(audio, legacy);
        let asr = self.lock().asr.clone();
        let result = match block_on(asr.transcribe(design)) {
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
            guard.llm = Arc::new(OllamaLlm::new(endpoint, model));
        }
        if !enabled {
            guard.llm_machine.reset_unconfigured();
            guard.llm_error = None;
        }
    }

    fn ensure_asr_model(&self, model_id: &str) {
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

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|err| err.into_inner())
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
    use crate::traits::{AsrCaps, BackendHealth, LlmBackend, PrepareOpts};
    use crate::types::{ChatRequest, ChatResult};
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::mpsc;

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
        let root = std::env::temp_dir().join(format!(
            "smartvoice-bm-{}-{}",
            std::process::id(),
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
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            assert_eq!(err.code(), Some(ErrorCode::SwitchFailed));
        } else {
            assert_eq!(err.code(), Some(ErrorCode::UnsupportedPlatform));
        }
        assert_eq!(mgr.asr_model(), "whisper-base");

        let err = mgr
            .switch(Role::Asr, BackendKind::LanServer, "qwen", None, &search)
            .unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::SwitchFailed));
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
    fn prepare_sees_a_local_file_and_does_not_probe_the_network() {
        let root = scratch();
        let search = empty_search(&root);
        std::fs::create_dir_all(&search.platform_dir).unwrap();
        std::fs::write(
            search.platform_dir.join("ggml-base.bin"),
            b"not-a-real-model",
        )
        .unwrap();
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
}
