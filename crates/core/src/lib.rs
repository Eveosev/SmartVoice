//! Pipeline facade used by the Tauri shell.
//!
//! hold hotkey → capture 16 kHz PCM → local whisper.cpp → insert text → history.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, TryLockError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod align;
mod assist;
mod catalog;
mod library;
mod punctuation;
mod rolling;
mod stream;

pub use assist::{AssistMode, AssistRequest, AssistResponse, AssistTurn};
pub use catalog::{
    build_catalog, catalog_query_offline, model_index, CatalogModel, CatalogQuery, DownloadSnap,
    EndpointProbe, EndpointView, VerifyTarget,
};
pub use library::{ImportStrategy, LibraryBundle, LibraryImportReport, LIBRARY_FORMAT_VERSION};

use serde::{Deserialize, Serialize};
use smartvoice_asr::{
    build_initial_prompt, default_models_dir, listed_asr_models, resolve_language_hint, status_for,
    AsrBackend, AsrRequest, ModelSearch, ModelSpec, ModelStatus, ScriptedBackend,
};
use smartvoice_audio::{
    list_input_devices, play_chime_async, AudioCapture, AudioChunk, AudioDeviceInfo, ChimeCue,
    OutputMuteManager, SoundPreset, VadConfig, VadEngineKind,
};
use smartvoice_backend::{
    ggml_present, negotiate_local_omni, BackendProfile, DictateReport, OsSecretStore, SecretStore,
    StreamConfig, ASR_KEY_ACCOUNT, LLM_KEY_ACCOUNT,
};
use smartvoice_hotkey::{HotkeyWatcher, KeyBinding};
use smartvoice_inject::{default_injector, FocusKind, Injector};
use smartvoice_kb::{
    apply_rewrite, CardQuery, ContextSnapshot, CorrectionEvent, EntityCard, HotwordSet,
    ImportReport, KbStore, RetrievalLogEntry, RetrievalOutcome,
};
use smartvoice_llm::{llm_is_cloud, polish_system, validate_polish, PolishRequest};
use smartvoice_storage::{AppSettings, HistoryRecord};
use thiserror::Error;
use uuid::Uuid;

pub use align::{tokenize, Revision, StableAligner, TextLayers, Unit};
pub use rolling::{stream_log_enabled, stream_trace, PartialEvent};
pub use smartvoice_audio::{
    ChimeCue as RecordingChimeCue, OutputMuteManager as SystemOutputMute,
    SoundPreset as RecordingSoundPreset, VadConfig as AudioVadConfig,
    VadEngineKind as AudioVadEngineKind,
};
pub use smartvoice_backend::{
    detect_hardware, host_info, BackendKind, BackendManager, BackendState, BackendStatus,
    FallbackDecideReport, FallbackDecision, FallbackPolicy, HardwareInfo, HostInfo, OmniListener,
    OmniPhase, OmniSnapshot, Role, StatusListener, StreamMode, TestReport, BATCH_FALLBACK_NOTICE,
    STATUS_EVENT,
};
pub use smartvoice_hotkey::{
    known_key_names, HotkeyAction, HotkeyError, HotkeyEvent, KeyEventKind,
};
pub use smartvoice_inject::{capture_selected_text, replace_selected_text};
pub use smartvoice_storage::AppSettings as Settings;
pub use stream::{discard_reason, DiscardReason, StreamPhase, StreamSession};

pub const APP_NAME: &str = "SmartVoice";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Build an audio VAD configuration from persisted settings.
pub fn vad_config_from_settings(settings: &AppSettings) -> VadConfig {
    VadConfig {
        engine: VadEngineKind::parse(&settings.vad_engine),
        threshold: settings.vad_threshold.clamp(0.1, 0.95),
        margin_db: settings.vad_margin_db,
        min_speech_ms: settings.stream_min_speech_ms,
        short_pause_ms: 450,
        long_pause_ms: 1_200,
    }
}

/// Play a short synthesized preview chime for the given preset name (`off`/`soft`/`kalimba`/`wood`).
pub fn preview_recording_sound(preset: &str) {
    play_chime_async(SoundPreset::parse(preset), ChimeCue::Start);
}

fn omni_idle_timeout(secs: u64) -> Option<Duration> {
    (secs > 0).then(|| Duration::from_secs(secs))
}
/// Hard cap for the final whisper pass after release. Past this, the session
/// ends with [`RECOGNITION_TIMEOUT_NOTICE`] and the overlay returns to idle.
pub const FINAL_PASS_TIMEOUT: Duration = Duration::from_secs(20);
pub const RECOGNITION_TIMEOUT_NOTICE: &str = "识别超时，请再试一次";
/// Shown when release finds no voiced speech. The overlay fades this out in under 300ms.
pub const NO_SPEECH_NOTICE: &str = "没听到说话";

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("audio: {0}")]
    Audio(#[from] smartvoice_audio::AudioError),
    #[error("asr: {0}")]
    Asr(#[from] smartvoice_asr::AsrError),
    #[error("inject: {0}")]
    Inject(#[from] smartvoice_inject::InjectError),
    #[error("storage: {0}")]
    Storage(#[from] smartvoice_storage::StorageError),
    #[error("already recording")]
    AlreadyRecording,
    #[error("not recording")]
    NotRecording,
    #[error("kb: {0}")]
    Kb(#[from] smartvoice_kb::KbError),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("{0}")]
    Message(String),
}

pub use smartvoice_kb::{
    CardQuery as KbCardQuery, EntityAlias, EntityCard as KbEntityCard,
    ImportReport as KbImportReport, RetrievalLogEntry as KbRetrievalLogEntry,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DictationPhase {
    Idle,
    Recording,
    Transcribing,
    Downloading { received: u64, total: Option<u64> },
}

impl Default for DictationPhase {
    fn default() -> Self {
        Self::Idle
    }
}

/// Phase, live flag, and final epoch. Not the engine mutex.
///
/// The watchdog and the hotkey pump read and reset these while a final pass
/// is stuck inside `whisper_full`. That pass must not be required to drop the
/// engine mutex first.
pub struct SessionControl {
    state: Mutex<SessionState>,
}

struct SessionState {
    phase: DictationPhase,
    live: bool,
    epoch: u64,
    recovery: Option<u64>,
    completing: bool,
}

fn next_epoch(epoch: u64) -> u64 {
    epoch.wrapping_add(1).max(1)
}

impl SessionControl {
    fn shared() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(SessionState {
                phase: DictationPhase::Idle,
                live: false,
                epoch: 0,
                recovery: None,
                completing: false,
            }),
        })
    }

    pub fn phase(&self) -> DictationPhase {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .phase
            .clone()
    }

    pub fn set_phase(&self, phase: DictationPhase) {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        if state.recovery.is_some() && phase != DictationPhase::Idle {
            return;
        }
        if phase == DictationPhase::Recording && state.phase != DictationPhase::Recording {
            state.epoch = next_epoch(state.epoch);
        }
        if phase == DictationPhase::Idle {
            state.completing = false;
        }
        state.phase = phase;
    }

    pub fn is_live(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .live
    }

    pub fn set_live(&self, live: bool) {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        if !live || state.recovery.is_none() {
            state.live = live;
        }
    }

    pub fn epoch(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .epoch
    }

    pub fn bump_epoch(&self) -> u64 {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        state.epoch = next_epoch(state.epoch);
        state.epoch
    }

    /// Idle → Recording, under the phase mutex so a watchdog reset cannot
    /// interleave and leave `live` set on a phase it just cleared.
    pub fn claim_recording_if_idle(&self) -> Result<(), CoreError> {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        if state.recovery.is_some() {
            return Err(CoreError::Message(RECOVERY_NOTICE.into()));
        }
        if state.phase != DictationPhase::Idle {
            return Err(CoreError::AlreadyRecording);
        }
        state.epoch = next_epoch(state.epoch);
        state.phase = DictationPhase::Recording;
        state.live = true;
        state.completing = false;
        Ok(())
    }

    pub fn is_recovering(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .recovery
            .is_some()
    }

    pub fn is_current(&self, epoch: u64) -> bool {
        let state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        state.epoch == epoch && state.recovery.is_none()
    }

    /// Serialize publication with epoch changes. The callback must not take Engine.
    pub fn with_epoch(&self, epoch: u64, phase: &DictationPhase, publish: impl FnOnce()) {
        let state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        let phase_matches = state.phase == *phase
            || (matches!(phase, DictationPhase::Downloading { .. })
                && state.phase == DictationPhase::Transcribing);
        if state.epoch == epoch && phase_matches {
            publish();
        }
    }

    pub fn claim_release(&self, capture: &smartvoice_audio::CaptureView) -> Option<u64> {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        if state.phase != DictationPhase::Recording || state.recovery.is_some() {
            return None;
        }
        capture.release_input();
        state.phase = DictationPhase::Transcribing;
        Some(state.epoch)
    }

    pub fn complete_recovery(&self, epoch: u64) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        if state.recovery != Some(epoch) || state.epoch != epoch {
            return false;
        }
        state.recovery = None;
        true
    }

    pub fn claim_completion(&self, epoch: u64) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        if state.epoch != epoch || state.recovery.is_some() || state.completing {
            return false;
        }
        state.completing = true;
        true
    }

    pub fn release_completion(&self, epoch: u64) {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        if state.epoch == epoch {
            state.completing = false;
        }
    }

    pub fn finish_if_current(&self, epoch: u64) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        if state.epoch != epoch || state.recovery.is_some() {
            return false;
        }
        state.phase = DictationPhase::Idle;
        state.live = false;
        state.completing = false;
        true
    }
}

pub const RECOVERY_NOTICE: &str = "识别服务正在恢复，请稍后再试；若持续无法恢复，请重启应用";

/// What the overlay shows after a timeout. Built without the engine mutex.
pub struct AbandonedSession {
    pub epoch: u64,
    pub phase: DictationPhase,
    pub error: &'static str,
}

/// Reset phase, `session_live`, and the epoch. Does not touch the engine mutex,
/// the microphone, or the whisper context.
pub fn reset_abandoned_session(control: &SessionControl) -> AbandonedSession {
    let mut state = control.state.lock().unwrap_or_else(|err| err.into_inner());
    abandon_state(&mut state)
}

fn abandon_state(state: &mut SessionState) -> AbandonedSession {
    state.epoch = next_epoch(state.epoch);
    state.live = false;
    state.phase = DictationPhase::Idle;
    state.completing = false;
    state.recovery = Some(state.epoch);
    let epoch = state.epoch;
    eprintln!(
        "smartvoice: t={} step=reset-session epoch={epoch} phase=Idle",
        wall_ms()
    );
    AbandonedSession {
        epoch,
        phase: DictationPhase::Idle,
        error: RECOGNITION_TIMEOUT_NOTICE,
    }
}

pub fn reset_abandoned_session_for(
    control: &SessionControl,
    expected_epoch: u64,
) -> Option<AbandonedSession> {
    let mut state = control.state.lock().unwrap_or_else(|err| err.into_inner());
    if state.epoch != expected_epoch
        || state.recovery.is_some()
        || state.completing
        || !matches!(
            state.phase,
            DictationPhase::Transcribing | DictationPhase::Downloading { .. }
        )
    {
        return None;
    }
    Some(abandon_state(&mut state))
}

pub fn stop_without_engine_lock(
    control: &SessionControl,
    capture: &Mutex<AudioCapture>,
    expected_epoch: u64,
) -> Result<DictationOutcome, CoreError> {
    if control.epoch() != expected_epoch || !control.is_recovering() {
        return Err(CoreError::NotRecording);
    }
    let stopped = capture
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .stop_detailed()?;
    let mut out = timeout_record(stopped.duration_ms);
    out.notice = Some(RECOVERY_NOTICE.into());
    Ok(out)
}

struct LockHolder {
    name: &'static str,
}

/// Engine mutex plus the name of the thread that currently holds it.
pub struct EngineLock {
    inner: Mutex<Engine>,
    holder: Mutex<Option<LockHolder>>,
}

pub struct EngineGuard<'a> {
    guard: MutexGuard<'a, Engine>,
    holder: &'a Mutex<Option<LockHolder>>,
    name: &'static str,
    acquired: Instant,
    trace: bool,
}

impl Drop for EngineGuard<'_> {
    fn drop(&mut self) {
        if self.trace {
            let held_ms = self.acquired.elapsed().as_millis();
            eprintln!(
                "smartvoice: t={} step=engine-lock-release holder={} held_ms={held_ms}",
                wall_ms(),
                self.name
            );
        }
        if let Ok(mut slot) = self.holder.lock() {
            if slot.as_ref().is_some_and(|held| held.name == self.name) {
                *slot = None;
            }
        }
    }
}

impl std::ops::Deref for EngineGuard<'_> {
    type Target = Engine;
    fn deref(&self) -> &Engine {
        &self.guard
    }
}

impl std::ops::DerefMut for EngineGuard<'_> {
    fn deref_mut(&mut self) -> &mut Engine {
        &mut self.guard
    }
}

impl EngineLock {
    pub fn prepare_release(&self, epoch: u64) -> Result<Drafted, CoreError> {
        let mut engine = self
            .try_lock_for("finish-release", Duration::from_millis(200))
            .ok_or_else(|| CoreError::Message(RECOVERY_NOTICE.into()))?;
        let cleanup = engine.backends.capture_cleanup();
        engine.backend_session_finished = true;
        engine.preparing_release = true;
        let drafted = match engine.begin_release_for(epoch) {
            Ok(ReleaseStep::Done(out)) => Ok(Drafted::Done(out)),
            Ok(ReleaseStep::Pending(pending)) => engine.draft_joined(pending),
            Err(err) => Err(err),
        };
        engine.preparing_release = false;
        let done = matches!(drafted, Ok(Drafted::Done(_)));
        let control = engine.session_control();
        drop(engine);
        if done {
            cleanup.finish_backend();
            control.finish_if_current(epoch);
        }
        drafted
    }

    pub fn new(engine: Engine) -> Self {
        Self {
            inner: Mutex::new(engine),
            holder: Mutex::new(None),
        }
    }

    pub fn holder_name(&self) -> &'static str {
        self.holder
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .as_ref()
            .map(|held| held.name)
            .unwrap_or("none")
    }

    /// Sets the holder name and does not log. UI and the level pump use this.
    /// Poison is recovered. `None` means another thread holds the mutex.
    pub fn try_lock(&self, name: &'static str) -> Option<EngineGuard<'_>> {
        match self.inner.try_lock() {
            Ok(guard) => Some(self.adopt(name, guard, false, Duration::ZERO)),
            Err(TryLockError::Poisoned(err)) => {
                Some(self.adopt(name, err.into_inner(), false, Duration::ZERO))
            }
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// Block until the mutex is free. Logs the wait and the holder while blocked.
    pub fn lock_traced(&self, name: &'static str) -> EngineGuard<'_> {
        let started = Instant::now();
        let mut next_log = Duration::from_millis(30);
        loop {
            match self.inner.try_lock() {
                Ok(guard) => return self.adopt(name, guard, true, started.elapsed()),
                Err(TryLockError::Poisoned(err)) => {
                    return self.adopt(name, err.into_inner(), true, started.elapsed());
                }
                Err(TryLockError::WouldBlock) => {
                    if started.elapsed() >= next_log {
                        self.log_busy(name, started.elapsed());
                        next_log = started.elapsed() + Duration::from_secs(1);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    /// Give up after `budget`. Logs once when the wait crosses 30ms or the budget.
    pub fn try_lock_for(&self, name: &'static str, budget: Duration) -> Option<EngineGuard<'_>> {
        let started = Instant::now();
        let mut logged = false;
        loop {
            match self.inner.try_lock() {
                Ok(guard) => return Some(self.adopt(name, guard, true, started.elapsed())),
                Err(TryLockError::Poisoned(err)) => {
                    return Some(self.adopt(name, err.into_inner(), true, started.elapsed()));
                }
                Err(TryLockError::WouldBlock) => {
                    let waited = started.elapsed();
                    if waited >= budget {
                        if !logged {
                            self.log_busy(name, waited);
                        }
                        return None;
                    }
                    if !logged && waited >= Duration::from_millis(30) {
                        self.log_busy(name, waited);
                        logged = true;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    fn log_busy(&self, waiter: &str, waited: Duration) {
        eprintln!(
            "smartvoice: t={} step=engine-lock-busy waiter={waiter} holder={} wait_ms={}",
            wall_ms(),
            self.holder_name(),
            waited.as_millis()
        );
    }

    fn adopt<'a>(
        &'a self,
        name: &'static str,
        guard: MutexGuard<'a, Engine>,
        trace: bool,
        waited: Duration,
    ) -> EngineGuard<'a> {
        *self.holder.lock().unwrap_or_else(|err| err.into_inner()) = Some(LockHolder { name });
        if trace {
            eprintln!(
                "smartvoice: t={} step=engine-lock-acquire holder={name} wait_ms={}",
                wall_ms(),
                waited.as_millis()
            );
        }
        EngineGuard {
            guard,
            holder: &self.holder,
            name,
            acquired: Instant::now(),
            trace,
        }
    }
}

/// Open the microphone without the engine mutex.
///
/// A stuck final that still holds the engine mutex must not keep the next
/// press from recording. `NoInputDevice` keeps the claim so headless runs can
/// still move the hotkey state machine.
pub fn begin_without_engine_lock(
    control: &SessionControl,
    capture: &Mutex<smartvoice_audio::AudioCapture>,
    settings: &AppSettings,
) -> Result<(), CoreError> {
    control.claim_recording_if_idle()?;
    let mut mic = capture.lock().unwrap_or_else(|err| err.into_inner());
    if mic.is_running() {
        return Ok(());
    }
    mic.set_vad_config(vad_config_from_settings(settings));
    match mic.start_on(settings.mic_device_id.as_deref()) {
        Ok(()) => {
            eprintln!(
                "smartvoice: t={} step=begin-dictation result=ok phase=Recording deferred=1",
                wall_ms()
            );
            Ok(())
        }
        Err(smartvoice_audio::AudioError::NoInputDevice) => {
            eprintln!(
                "smartvoice: t={} step=begin-dictation result=ok phase=Recording mic=absent deferred=1",
                wall_ms()
            );
            Ok(())
        }
        Err(err) => {
            drop(mic);
            control.set_phase(DictationPhase::Idle);
            control.set_live(false);
            Err(err.into())
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DictationOutcome {
    pub record: HistoryRecord,
    pub injected: bool,
    /// Set when the recording was buffered or recovered. The UI must not treat it as pasted.
    #[serde(default)]
    pub notice: Option<String>,
}

/// Result of deciding a release before any whisper wait.
pub enum ReleaseStep {
    /// Short press, no voiced speech, or a hallucination preview.
    Done(DictationOutcome),
    /// Real speech. The final runs on its own whisper context; the draft is detached.
    Pending(PendingRelease),
}

/// In-flight draft handed off so the caller can drop the engine mutex.
pub struct PendingRelease {
    release_at: std::time::Instant,
    press_ms: u64,
    voiced_ms: u32,
    peak_run_ms: u32,
    noise_floor_db: i32,
    rolling: Option<rolling::RollingHandle>,
}

impl PendingRelease {
    pub fn join_draft(&mut self) {
        if let Some(handle) = self.rolling.as_mut() {
            handle.join();
        }
    }
}

pub enum Drafted {
    Done(DictationOutcome),
    Ready(WhisperJob),
}

/// Final pass prepared while the engine lock is held. `execute` does not take it.
pub struct WhisperJob {
    backends: Arc<BackendManager>,
    local: Option<Box<smartvoice_backend::LocalCaptureJob>>,
    cleanup: Box<smartvoice_backend::LocalCaptureJob>,
    backend_epoch: u64,
    chunk: AudioChunk,
    request: Box<AsrRequest>,
    model_id: String,
    search: ModelSearch,
    history_id: String,
    release_at: std::time::Instant,
    press_ms: u64,
    voiced_ms: u32,
    peak_run_ms: u32,
    noise_floor_db: i32,
    /// When `step=final-start` was logged. `final-span` measures from here.
    final_started: std::time::Instant,
    rolling_report: Option<rolling::RollingReport>,
}

/// Opaque dictate result. Keeps the backend report type inside this crate.
pub struct WhisperRun {
    report: Result<DictateReport, CoreError>,
}

pub struct BackendPollJob {
    backends: Arc<BackendManager>,
    search: ModelSearch,
}

pub struct BackendPollResult(Vec<smartvoice_backend::RecoveredAudio>);

impl BackendPollJob {
    pub fn execute(self) -> BackendPollResult {
        BackendPollResult(self.backends.poll_remote(&self.search))
    }
}

impl WhisperJob {
    pub fn finish_backend(&self) {
        self.cleanup.finish_backend();
    }

    fn clear_budget(&self) {
        self.cleanup.clear_final_budget();
    }

    pub fn execute(&self, mut on_download: impl FnMut(u64, Option<u64>)) -> WhisperRun {
        if let Some(local) = &self.local {
            local.arm_final_budget(FINAL_PASS_TIMEOUT);
        }
        let started = std::time::Instant::now();
        eprintln!(
            "smartvoice: t={} step=final-device device={} model={}",
            wall_ms(),
            self.backends.final_device_label(),
            self.model_id
        );
        let report = if let Some(local) = &self.local {
            local
                .execute(
                    &self.chunk,
                    &self.request,
                    &self.model_id,
                    &self.search,
                    &mut on_download,
                )
                .map(|transcript| DictateReport::Paste {
                    transcript,
                    recovered: Vec::new(),
                })
        } else {
            self.backends.dictate_for(
                self.backend_epoch,
                &self.chunk,
                &self.request,
                &self.model_id,
                &self.search,
                &mut on_download,
                &self.history_id,
            )
        }
        .map_err(CoreError::from);
        // Always, including when the pass errors. A hang has no line until it returns.
        let decode_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let threads = self
            .local
            .as_ref()
            .map(|local| local.final_threads())
            .unwrap_or(0);
        eprintln!(
            "smartvoice: final decode_ms={decode_ms} audio_ms={} threads={threads} samples={}",
            self.audio_ms(),
            self.samples()
        );
        if rolling::stream_log_enabled() {
            eprintln!(
                "smartvoice: t={} step=final-span since_final_start_ms={} decode_ms={decode_ms}",
                wall_ms(),
                elapsed_ms(self.final_started)
            );
        }
        WhisperRun { report }
    }

    fn audio_ms(&self) -> u64 {
        self.chunk.duration_ms()
    }

    fn samples(&self) -> usize {
        self.chunk.pcm.len()
    }
}

pub struct Paths {
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub settings_path: PathBuf,
    pub models_dir: PathBuf,
}

impl Paths {
    pub fn resolve() -> Self {
        let data_dir = std::env::var("SMARTVOICE_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| {
                dirs::data_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join("smartvoice")
            });
        Self {
            db_path: data_dir.join("smartvoice.db"),
            settings_path: data_dir.join("settings.json"),
            models_dir: default_models_dir(),
            data_dir,
        }
    }
}

pub struct Engine {
    pub settings: AppSettings,
    pub paths: Paths,
    kb: KbStore,
    punctuation_model: Option<punctuation::Model>,
    capture: Arc<Mutex<AudioCapture>>,
    injector: Box<dyn Injector>,
    /// Shared with the hotkey pump and the watchdog. Not guarded by [`EngineLock`].
    control: Arc<SessionControl>,
    scripted: Option<ScriptedBackend>,
    session_ctx: ContextSnapshot,
    session_hotwords: HotwordSet,
    /// Model id frozen at press time. Finish must not follow a mid-session edit.
    session_model_id: String,
    /// End-of-turn polish decision frozen with the backend.
    session_polish: bool,
    session_notice: Option<&'static str>,
    commit_epoch: Option<u64>,
    backend_session_finished: bool,
    preparing_release: bool,
    session: Option<StreamSession>,
    rolling: Option<rolling::RollingHandle>,
    pending_rolling: Option<rolling::RollingLaunch>,
    /// Settings changed while a press was live. Applied after the press ends.
    profile_dirty: bool,
    /// `local_omni_enabled` changed during that press. Flush starts or stops the child.
    omni_deferred: bool,
    /// Last request passed to ASR. Read by tests; also useful when tracing a session.
    #[allow(dead_code)]
    last_asr: Option<AsrRequest>,
    backends: Arc<BackendManager>,
    /// Public settings. Readers do not take the engine mutex, so a draft or
    /// final pass cannot stall the settings page.
    settings_snap: Arc<RwLock<AppSettings>>,
    /// Full card list for the dictionary page when the engine mutex is busy.
    cards_snap: Arc<RwLock<Vec<EntityCard>>>,
    secrets: Arc<dyn SecretStore>,
    downloads: Arc<Mutex<BTreeMap<String, catalog::DownloadJob>>>,
    endpoint_health: Mutex<BTreeMap<String, catalog::EndpointHealth>>,
    /// Account → secret. `None` means we already looked and the keychain was empty.
    secret_cache: Mutex<BTreeMap<String, Option<String>>>,
    /// Models the user verified. The catalog grid does not hash on its own.
    verified_ids: Mutex<BTreeSet<String>>,
    /// Coordinates auto-muting system output while recording with crash recovery.
    output_mute: OutputMuteManager,
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.output_mute.restore_after_recording();
    }
}

impl Engine {
    pub fn load_punctuation_model(&mut self, path: &std::path::Path) -> Result<(), CoreError> {
        self.punctuation_model = Some(
            punctuation::Model::load(path).map_err(|err| CoreError::Message(err.to_string()))?,
        );
        Ok(())
    }

    fn punctuate(&mut self, text: String, detected_language: Option<&str>) -> String {
        if !self.settings.auto_punctuation || text.is_empty() {
            return text;
        }
        let language = detected_language
            .filter(|s| !s.is_empty() && *s != "auto")
            .or(self.settings.language.as_deref());
        punctuation::restore(&text, language, self.punctuation_model.as_mut())
    }

    pub fn open() -> Result<Self, CoreError> {
        let paths = Paths::resolve();
        Self::open_with_paths(paths, None)
    }

    pub fn open_with_paths(
        paths: Paths,
        scripted: Option<ScriptedBackend>,
    ) -> Result<Self, CoreError> {
        Self::open_with_secrets(paths, scripted, Arc::new(OsSecretStore))
    }

    pub fn open_with_secrets(
        paths: Paths,
        scripted: Option<ScriptedBackend>,
        secrets: Arc<dyn SecretStore>,
    ) -> Result<Self, CoreError> {
        let db = smartvoice_storage::Database::open(&paths.db_path)?;
        let kb = KbStore::open(db)?;
        let settings = AppSettings::load(&paths.settings_path);
        let backends = Arc::new(BackendManager::from_settings(
            &settings.model_id,
            settings.llm_enabled,
            &settings.llm_base_url,
            &settings.llm_model,
        ));
        backends.set_omni_idle_unload(omni_idle_timeout(settings.omni_idle_unload_secs));
        let output_mute = OutputMuteManager::new(Some(paths.data_dir.join(".output_mute_state")));
        if output_mute.recover_if_dirty() {
            eprintln!("smartvoice: recovered system audio output mute after previous crash");
        }
        let settings_snap = Arc::new(RwLock::new(settings.clone()));
        let cards_snap = Arc::new(RwLock::new(Vec::new()));
        let engine = Self {
            settings,
            paths,
            kb,
            punctuation_model: None,
            capture: Arc::new(Mutex::new(AudioCapture::new())),
            injector: default_injector(),
            control: SessionControl::shared(),
            scripted,
            session_ctx: ContextSnapshot::default(),
            session_hotwords: HotwordSet::default(),
            session_model_id: String::new(),
            session_polish: false,
            session_notice: None,
            commit_epoch: None,
            backend_session_finished: false,
            preparing_release: false,
            session: None,
            rolling: None,
            pending_rolling: None,
            profile_dirty: false,
            omni_deferred: false,
            last_asr: None,
            backends,
            settings_snap,
            cards_snap,
            secrets,
            downloads: Arc::new(Mutex::new(BTreeMap::new())),
            endpoint_health: Mutex::new(BTreeMap::new()),
            secret_cache: Mutex::new(BTreeMap::new()),
            verified_ids: Mutex::new(BTreeSet::new()),
            output_mute,
        };
        if engine.settings.asr_backend != "whisper_inproc" {
            let profile = engine.profile();
            let search = engine.model_search();
            if let Err(err) = engine.backends.apply_profile(&profile, &search) {
                eprintln!("smartvoice: remote backend not activated ({err})");
            }
        }
        engine.backends.refresh_initial(&engine.model_search());
        if engine.settings.local_omni_enabled
            && engine.settings.asr_warmup
            && engine.settings.asr_backend == "mlx_sidecar"
        {
            let id = engine.settings.local_omni_model.clone();
            if let Err(err) = engine.launch_omni(&id) {
                eprintln!("smartvoice: sglang-omni 未启动（{err}）");
            }
        }
        engine.kick_asr_warmup();
        let _ = engine.settings_view();
        engine.refresh_cards_snap();
        Ok(engine)
    }

    pub fn phase(&self) -> DictationPhase {
        self.control.phase()
    }

    pub fn set_phase(&self, phase: DictationPhase) {
        self.control.set_phase(phase);
    }

    pub fn session_live(&self) -> bool {
        self.control.is_live()
    }

    pub fn set_session_live(&self, live: bool) {
        self.control.set_live(live);
    }

    pub fn final_epoch(&self) -> u64 {
        self.control.epoch()
    }

    pub fn session_control(&self) -> Arc<SessionControl> {
        Arc::clone(&self.control)
    }

    pub fn capture_handle(&self) -> Arc<Mutex<AudioCapture>> {
        Arc::clone(&self.capture)
    }

    pub fn backend_handle(&self) -> Arc<BackendManager> {
        Arc::clone(&self.backends)
    }

    pub fn output_mute_handle(&self) -> OutputMuteManager {
        self.output_mute.clone()
    }

    pub fn backend_poll_job(&self) -> BackendPollJob {
        BackendPollJob {
            backends: Arc::clone(&self.backends),
            search: self.model_search(),
        }
    }

    pub fn apply_backend_poll(&mut self, result: &BackendPollResult) {
        self.apply_recovered(&result.0);
    }

    fn capture_mut(&self) -> MutexGuard<'_, AudioCapture> {
        self.capture.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// Latest microphone level while a capture is running, else `0.0`.
    pub fn audio_level(&self) -> f32 {
        self.capture_mut().level()
    }

    /// Partial / tentative / revision events queued by the rolling feeder.
    pub fn take_partials(&self) -> Vec<PartialEvent> {
        self.rolling
            .as_ref()
            .map(|rolling| rolling.take_events())
            .unwrap_or_default()
    }

    pub fn hotkey_binding(&self) -> KeyBinding {
        KeyBinding {
            action: HotkeyAction::Dictation,
            key: self.settings.hotkey.clone(),
            hold_to_talk: self.settings.hold_to_talk,
        }
    }

    pub fn save_settings(&mut self, mut settings: AppSettings) -> Result<(), CoreError> {
        settings.migrate_catalog_models();
        self.absorb_secret(&mut settings.asr_api_key, ASR_KEY_ACCOUNT)?;
        self.absorb_secret(&mut settings.llm_api_key, LLM_KEY_ACCOUNT)?;
        settings.asr_has_key = self.load_secret(ASR_KEY_ACCOUNT).is_some();
        settings.llm_has_key = self.load_secret(LLM_KEY_ACCOUNT).is_some();
        settings.asr_api_key = None;
        settings.llm_api_key = None;
        let previous = self.settings.clone();
        let was_dirty = self.profile_dirty;
        let was_omni = self.omni_deferred;
        self.settings = settings;
        self.backends
            .set_omni_idle_unload(omni_idle_timeout(self.settings.omni_idle_unload_secs));
        if self.session_live() {
            self.profile_dirty = true;
            if previous.local_omni_enabled != self.settings.local_omni_enabled {
                self.omni_deferred = true;
            }
            if let Err(err) = self.settings.save(&self.paths.settings_path) {
                self.settings = previous;
                self.profile_dirty = was_dirty;
                self.omni_deferred = was_omni;
                self.backends
                    .set_omni_idle_unload(omni_idle_timeout(self.settings.omni_idle_unload_secs));
                return Err(err.into());
            }
            let _ = self.settings_view();
            return Ok(());
        }
        let search = self.model_search();
        if let Err(err) = self.backends.apply_profile(&self.profile(), &search) {
            self.settings = previous;
            self.backends
                .set_omni_idle_unload(omni_idle_timeout(self.settings.omni_idle_unload_secs));
            return Err(err.into());
        }
        self.profile_dirty = false;
        self.settings.save(&self.paths.settings_path)?;
        let _ = self.settings_view();
        if self.omni_deferred {
            // A press already stored the new switch. This idle save must run
            // that stop/start, not forget it because the flag did not change again.
            self.apply_deferred_omni();
        } else {
            self.reconcile_omni(&previous);
        }
        Ok(())
    }

    pub fn settings_view(&self) -> AppSettings {
        let mut settings = self.settings.clone();
        settings.asr_api_key = None;
        settings.llm_api_key = None;
        settings.asr_has_key = self.load_secret(ASR_KEY_ACCOUNT).is_some();
        settings.llm_has_key = self.load_secret(LLM_KEY_ACCOUNT).is_some();
        *self
            .settings_snap
            .write()
            .unwrap_or_else(|err| err.into_inner()) = settings.clone();
        settings
    }

    /// Settings snapshot. The lock is not the engine mutex and is not held
    /// across inference.
    pub fn settings_handle(&self) -> Arc<RwLock<AppSettings>> {
        Arc::clone(&self.settings_snap)
    }

    /// Card snapshot. The dictionary page reads this when the engine mutex is busy.
    pub fn cards_handle(&self) -> Arc<RwLock<Vec<EntityCard>>> {
        Arc::clone(&self.cards_snap)
    }

    fn refresh_cards_snap(&self) {
        let cards = self
            .kb
            .list_cards(CardQuery {
                search: None,
                project_id: None,
                include_deleted: false,
                limit: 10_000,
            })
            .unwrap_or_default();
        *self
            .cards_snap
            .write()
            .unwrap_or_else(|err| err.into_inner()) = cards;
    }

    pub fn secrets_handle(&self) -> Arc<dyn SecretStore> {
        Arc::clone(&self.secrets)
    }

    fn peek_secret(&self, account: &str) -> Option<Option<String>> {
        self.secret_cache
            .lock()
            .ok()
            .and_then(|guard| guard.get(account).cloned())
    }

    fn remember_secret(&self, account: &str, value: Option<String>) {
        let value = value.filter(|item| !item.is_empty());
        if let Ok(mut guard) = self.secret_cache.lock() {
            guard.insert(account.to_string(), value);
        }
    }

    pub fn remember_secrets(&self, pairs: &[(String, Option<String>)]) {
        for (account, value) in pairs {
            self.remember_secret(account, value.clone());
        }
    }

    /// Keychain read on a miss. The models page uses [`peek_secret`] so the first
    /// paint does not wait on the keychain.
    fn load_secret(&self, account: &str) -> Option<String> {
        if let Some(cached) = self.peek_secret(account) {
            return cached;
        }
        let value = self
            .secrets
            .get(account)
            .ok()
            .flatten()
            .filter(|item| !item.is_empty());
        self.remember_secret(account, value.clone());
        value
    }

    pub fn list_history(&self, limit: u32) -> Result<Vec<HistoryRecord>, CoreError> {
        Ok(self.kb.db().list_history(limit)?)
    }

    pub fn list_cards(&self, q: CardQuery) -> Result<Vec<EntityCard>, CoreError> {
        let unfiltered = q.search.is_none() && q.project_id.is_none() && !q.include_deleted;
        let cards = self.kb.list_cards(q)?;
        if unfiltered {
            *self
                .cards_snap
                .write()
                .unwrap_or_else(|err| err.into_inner()) = cards.clone();
        }
        Ok(cards)
    }

    pub fn upsert_card(&mut self, card: EntityCard) -> Result<EntityCard, CoreError> {
        let saved = self.kb.upsert_card(card)?;
        self.refresh_cards_snap();
        Ok(saved)
    }

    pub fn find_duplicate_card(
        &self,
        name: &str,
        aliases: &[String],
        misrecognitions: &[String],
        exclude_id: Option<&str>,
    ) -> Result<Option<smartvoice_kb::DuplicateHit>, CoreError> {
        Ok(self
            .kb
            .find_duplicate(name, aliases, misrecognitions, exclude_id)?)
    }

    pub fn delete_card(&mut self, id: &str) -> Result<(), CoreError> {
        self.kb.delete_card(id)?;
        self.refresh_cards_snap();
        Ok(())
    }

    pub fn import_cards_csv(&mut self, csv: &str) -> Result<ImportReport, CoreError> {
        let report = self.kb.import_csv(csv)?;
        self.refresh_cards_snap();
        Ok(report)
    }

    pub fn export_cards_csv(&self) -> Result<String, CoreError> {
        Ok(self.kb.export_csv()?)
    }

    pub fn confirm_correction(&mut self, id: i64) -> Result<(), CoreError> {
        self.kb.confirm_correction(id)?;
        self.refresh_cards_snap();
        Ok(())
    }

    pub fn update_history_text(
        &mut self,
        history_id: &str,
        new_text: &str,
    ) -> Result<Option<CorrectionEvent>, CoreError> {
        let rec = self
            .kb
            .db()
            .get_history(history_id)?
            .ok_or_else(|| CoreError::NotFound(history_id.to_string()))?;
        if rec.refined_text == new_text {
            return Ok(None);
        }
        self.kb.db().update_refined_text(history_id, new_text)?;
        self.kb
            .db()
            .insert_edit(history_id, &rec.refined_text, new_text, now_secs())?;
        Ok(self.kb.learn_from_edit(
            history_id,
            &rec.refined_text,
            new_text,
            None,
            self.session_ctx.project_id.as_deref(),
        )?)
    }

    pub fn add_term_to_dictionary(
        &mut self,
        surface: &str,
        card_id: Option<&str>,
    ) -> Result<EntityCard, CoreError> {
        let card = self.kb.add_term(surface, card_id)?;
        self.refresh_cards_snap();
        Ok(card)
    }

    pub fn retrieval_debug(&self, history_id: &str) -> Result<Vec<RetrievalLogEntry>, CoreError> {
        Ok(self.kb.retrieval_log(history_id)?)
    }

    pub fn reject_retrieval(&mut self, history_id: &str, card_id: &str) -> Result<(), CoreError> {
        Ok(self.kb.record_reject(history_id, card_id)?)
    }

    /// Restore the raw transcript and down-rank cards that were rewritten into it.
    pub fn undo_rewrite(&mut self, history_id: &str) -> Result<(), CoreError> {
        let rec = self
            .kb
            .db()
            .get_history(history_id)?
            .ok_or_else(|| CoreError::NotFound(history_id.to_string()))?;
        let logs = self.kb.retrieval_log(history_id)?;
        self.kb
            .db()
            .update_refined_text(history_id, &rec.transcript)?;
        for row in logs {
            if row.action == "rewrite" {
                let _ = self.kb.record_reject(history_id, &row.card_id);
            }
        }
        Ok(())
    }

    pub fn list_mics(&self) -> Result<Vec<AudioDeviceInfo>, CoreError> {
        Ok(list_input_devices()?)
    }

    pub fn list_models() -> Vec<ModelSpec> {
        listed_asr_models()
    }

    pub fn model_search_dir(&self) -> PathBuf {
        self.model_search().download_dir()
    }

    fn model_search(&self) -> ModelSearch {
        let mut search = ModelSearch::from_env(self.settings.models_dir.as_deref());
        // Core tests use `unique_paths` (`smartvoice-core-test-<pid>-<n>`).
        // Those engines must not also scan SMARTVOICE_MODELS_DIR or
        // ~/.cache/smartvoice/models. Match the directory name: Path::starts_with
        // treats `…-15` as a different component from `…-<pid>`.
        let marker = format!("smartvoice-core-test-{}", std::process::id());
        let private_fixture = self
            .paths
            .models_dir
            .components()
            .any(|component| component.as_os_str().to_string_lossy().starts_with(&marker));
        if private_fixture {
            search.env_dir = None;
            search.platform_dir = self.paths.models_dir.clone();
            search.xdg_dir = self.paths.models_dir.clone();
            return search;
        }
        // Engine paths.models_dir is the platform/download dest for this process
        // (may be overridden by SMARTVOICE_DATA_DIR tests).
        if search.env_dir.is_none() {
            search.platform_dir = self.paths.models_dir.clone();
        }
        search
    }

    pub fn model_status(&self) -> Result<ModelStatus, CoreError> {
        model_status_for(&self.settings, &self.paths.models_dir)
    }

    pub fn ensure_model(
        &mut self,
        on_progress: impl FnMut(u64, Option<u64>),
    ) -> Result<PathBuf, CoreError> {
        self.set_phase(DictationPhase::Downloading {
            received: 0,
            total: None,
        });
        let search = self.model_search();
        let mut on_progress = on_progress;
        let result = self
            .backends
            .fetch_model(&self.settings.model_id, &search, &mut on_progress);
        if result.is_ok() {
            self.backends.note_asr_success();
        }
        self.set_phase(DictationPhase::Idle);
        result.map_err(Into::into)
    }

    pub fn begin_dictation(&mut self) -> Result<(), CoreError> {
        if self.control.is_recovering() {
            return Err(CoreError::Message(RECOVERY_NOTICE.into()));
        }
        let phase = self.phase();
        let mic_up = self.capture_mut().is_running();
        // A hotkey that could not take the engine mutex already claimed Recording
        // and may already have opened the device. Finish the session setup.
        if matches!(phase, DictationPhase::Recording) && mic_up && self.session.is_some() {
            return Err(CoreError::AlreadyRecording);
        }
        if !matches!(phase, DictationPhase::Idle | DictationPhase::Recording) {
            return Err(CoreError::AlreadyRecording);
        }
        smartvoice_asr::reset_decode_timing();
        self.flush_deferred_profile();
        stream_trace("step=begin-dictation");
        // Overlap model load with the press. The call returns as soon as the thread starts.
        self.kick_asr_warmup();
        // Hotword selection stays on the dictation worker, never on the hotkey tap thread.
        self.session_ctx = self.current_context();
        self.session_hotwords = match self.kb.select_hotwords(&self.session_ctx) {
            Ok(hotwords) => hotwords,
            Err(err) => {
                let _ = self.capture_mut().stop();
                return Err(err.into());
            }
        };
        self.arm_session();
        self.start_rolling();
        if phase == DictationPhase::Idle {
            self.control.claim_recording_if_idle()?;
        }
        if !self.capture_mut().is_running() {
            self.capture_mut()
                .set_vad_config(vad_config_from_settings(&self.settings));
            let started = self
                .capture_mut()
                .start_on(self.settings.mic_device_id.as_deref());
            if let Err(err) = started {
                self.detach_rolling();
                self.finish_session();
                return Err(err.into());
            }
        }
        if self.phase() != DictationPhase::Recording {
            self.capture_mut().release_input();
            return Err(CoreError::NotRecording);
        }
        if self.settings.mute_output_while_recording {
            self.output_mute.mute_for_recording();
        } else {
            play_chime_async(
                SoundPreset::parse(&self.settings.recording_sound),
                ChimeCue::Start,
            );
        }
        self.launch_rolling();
        stream_trace("step=capture-start");
        Ok(())
    }

    pub fn finish_dictation(
        &mut self,
        on_download: impl FnMut(u64, Option<u64>),
    ) -> Result<DictationOutcome, CoreError> {
        match self.begin_release()? {
            ReleaseStep::Done(out) => Ok(out),
            ReleaseStep::Pending(pending) => self.finish_joined(pending, on_download),
        }
    }

    /// Stop an active recording and return recognized text without pasting to
    /// the foreground app (used by Ask Card voice instruction input).
    pub fn finish_assist_voice(&mut self) -> Result<String, CoreError> {
        let view = self.capture_mut().view();
        let _ = self
            .control
            .claim_release(&view)
            .ok_or(CoreError::NotRecording)?;
        self.capture_mut().release_input();
        self.output_mute.restore_after_recording();
        self.detach_rolling();
        let stopped = self.capture_mut().stop_detailed()?;
        if !stopped.saw_speech {
            play_chime_async(
                SoundPreset::parse(&self.settings.recording_sound),
                ChimeCue::Cancel,
            );
            self.finish_session();
            return Ok(String::new());
        }
        play_chime_async(
            SoundPreset::parse(&self.settings.recording_sound),
            ChimeCue::Stop,
        );
        let (ctx, hotwords) = self.hotwords_for_turn()?;
        let request = AsrRequest {
            language_hint: resolve_language_hint(self.settings.language.as_deref()),
            hotwords: hotwords.surfaces.clone(),
            initial_prompt: build_initial_prompt(
                self.settings.language.as_deref(),
                &hotwords.prompt_suffix,
            ),
        };
        let model_id = self.model_id_for_turn();
        let history_id = Uuid::new_v4().to_string();
        let transcript_result = if let Some(scripted) = &self.scripted {
            scripted
                .transcribe(&stopped.chunk, &request)
                .map(|t| t.text)
                .map_err(CoreError::from)
        } else {
            let mut no_progress = |_: u64, _: Option<u64>| {};
            self.backends
                .dictate(
                    &stopped.chunk,
                    &request,
                    &model_id,
                    &self.model_search(),
                    &mut no_progress,
                    &history_id,
                )
                .map(|report| match report {
                    DictateReport::Paste { transcript, .. } => transcript.text,
                    DictateReport::Saved { transcript, .. } => transcript,
                })
                .map_err(CoreError::from)
        };
        self.finish_session();
        let raw = transcript_result?.trim().to_string();
        if raw.is_empty() || stream::is_hallucination_phrase(&raw) {
            return Ok(String::new());
        }
        let outcome = self.kb.retrieve(
            &smartvoice_kb::Transcript {
                text: raw.clone(),
                detected_language: self.settings.language.clone(),
                token_conf: Vec::new(),
            },
            &ctx,
        )?;
        Ok(apply_rewrite(&raw, &outcome.rewrite))
    }

    /// Classify the take before any draft join or final pass.
    ///
    /// A short press or no voiced speech detaches the draft and returns
    /// immediately. A hallucination preview does the same. Only a take that
    /// passed the energy gate reaches the final, and that final does not wait
    /// on the draft slot.
    pub fn begin_release(&mut self) -> Result<ReleaseStep, CoreError> {
        let view = self.capture_mut().view();
        let epoch = self
            .control
            .claim_release(&view)
            .ok_or(CoreError::NotRecording)?;
        self.begin_release_for(epoch)
    }

    pub fn begin_release_for(&mut self, epoch: u64) -> Result<ReleaseStep, CoreError> {
        if !self.control.is_current(epoch) || self.phase() != DictationPhase::Transcribing {
            return Err(CoreError::NotRecording);
        }
        let release_at = std::time::Instant::now();
        self.capture_mut().release_input();
        self.output_mute.restore_after_recording();
        let snap = self.capture_mut().speech_snapshot();
        let preview = self
            .rolling
            .as_ref()
            .map(|handle| handle.report().stream_text)
            .unwrap_or_default();
        let discard = release_decision(snap.duration_ms, snap.saw_speech, &preview);
        stream_trace(&format!(
            "step=release press_ms={} voiced_ms={} run_ms={} noise_floor={} saw_speech={} vad={} decision={}",
            snap.duration_ms,
            snap.voiced_ms,
            snap.peak_run_ms,
            snap.noise_floor_db,
            snap.saw_speech as u8,
            snap.vad_engine,
            discard.unwrap_or("final")
        ));
        if let Some(decision) = discard {
            play_chime_async(
                SoundPreset::parse(&self.settings.recording_sound),
                ChimeCue::Cancel,
            );
            self.detach_rolling();
            stream_trace("step=draft-detach reason=discard");
            let duration_ms = self.stop_capture_ms();
            log_release(
                release_at,
                decision,
                snap.duration_ms,
                snap.voiced_ms,
                snap.peak_run_ms,
                snap.noise_floor_db,
            );
            log_session_summary(elapsed_ms(release_at), 0);
            return Ok(ReleaseStep::Done(self.no_speech_outcome(duration_ms)));
        }
        play_chime_async(
            SoundPreset::parse(&self.settings.recording_sound),
            ChimeCue::Stop,
        );
        let rolling = self.rolling.take();
        Ok(ReleaseStep::Pending(PendingRelease {
            release_at,
            press_ms: snap.duration_ms,
            voiced_ms: snap.voiced_ms,
            peak_run_ms: snap.peak_run_ms,
            noise_floor_db: snap.noise_floor_db,
            rolling,
        }))
    }

    fn finish_joined(
        &mut self,
        pending: PendingRelease,
        on_download: impl FnMut(u64, Option<u64>),
    ) -> Result<DictationOutcome, CoreError> {
        match self.draft_joined(pending)? {
            Drafted::Done(out) => Ok(out),
            Drafted::Ready(job) => self.run_job(job, on_download),
        }
    }

    /// Detach the draft and build the final. A stuck draft is not a timeout.
    pub fn draft_joined(&mut self, mut pending: PendingRelease) -> Result<Drafted, CoreError> {
        let report = pending.rolling.as_ref().map(|handle| handle.report());
        let abandoned = report.as_ref().is_some_and(|item| item.draft_abandoned);
        if let Some(handle) = pending.rolling.take() {
            stream_trace(&format!(
                "step=draft-detach reason=final abandoned={}",
                abandoned as u8
            ));
            handle.detach();
        }
        let drafts_dropped = report.as_ref().map(|item| item.stats.dropped).unwrap_or(0);
        let stopped = self.capture_mut().stop_detailed()?;
        let wait_ms = elapsed_ms(pending.release_at);
        Self::log_final_start(wait_ms, stopped.duration_ms, drafts_dropped);
        stream_trace(&format!(
            "step=final-start wait_ms={wait_ms} audio_ms={}",
            stopped.duration_ms
        ));
        if !stopped.saw_speech {
            log_release(
                pending.release_at,
                "no-speech",
                pending.press_ms,
                pending.voiced_ms,
                pending.peak_run_ms,
                pending.noise_floor_db,
            );
            log_session_summary(elapsed_ms(pending.release_at), 0);
            return Ok(Drafted::Done(self.no_speech_outcome(stopped.duration_ms)));
        }
        self.set_phase(DictationPhase::Transcribing);
        let (_ctx, hotwords) = self.hotwords_for_turn()?;
        let request = AsrRequest {
            language_hint: resolve_language_hint(self.settings.language.as_deref()),
            hotwords: hotwords.surfaces.clone(),
            initial_prompt: build_initial_prompt(
                self.settings.language.as_deref(),
                &hotwords.prompt_suffix,
            ),
        };
        if !hotwords.surfaces.is_empty() {
            eprintln!(
                "smartvoice: initial_prompt={}",
                request.initial_prompt.as_deref().unwrap_or("")
            );
        }
        self.last_asr = Some(request.clone());
        Ok(Drafted::Ready(WhisperJob {
            backends: Arc::clone(&self.backends),
            local: self.backends.local_capture_job().map(Box::new),
            cleanup: Box::new(self.backends.capture_cleanup()),
            backend_epoch: self.backends.config_epoch(),
            chunk: stopped.chunk,
            request: Box::new(request),
            model_id: self.model_id_for_turn(),
            search: self.model_search(),
            history_id: Uuid::new_v4().to_string(),
            release_at: pending.release_at,
            press_ms: pending.press_ms,
            voiced_ms: pending.voiced_ms,
            peak_run_ms: pending.peak_run_ms,
            noise_floor_db: pending.noise_floor_db,
            final_started: std::time::Instant::now(),
            rolling_report: report,
        }))
    }

    /// Epoch of the final that is about to run. The watchdog bumps it again.
    pub fn begin_final(&mut self) -> u64 {
        self.control.epoch()
    }

    /// The final never returned. Reset the session so the next press starts.
    ///
    /// A stuck Metal graph cannot be cancelled. This parks that context, clears
    /// the GPU permit, and installs a fresh whisper runtime. The stuck call is
    /// left running; a later return with the old epoch is ignored.
    ///
    /// Phase, live, and epoch flip in [`reset_abandoned_session`] and do not
    /// need this mutex. [`Self::finish_abandon`] is the part that does.
    pub fn abandon_stuck_final(&mut self) {
        let abandoned = reset_abandoned_session(&self.control);
        self.output_mute.restore_after_recording();
        let _ = stop_without_engine_lock(&self.control, &self.capture, abandoned.epoch);
        self.backends.abandon_stuck_asr();
        self.backends.set_dictation_live(false);
        self.backends.set_omni_busy(false);
        self.finish_abandon(abandoned.epoch);
    }

    /// Finish metadata cleanup after capture and backend recovery ran outside Engine.
    pub fn finish_abandon(&mut self, epoch: u64) {
        if self.control.epoch() != epoch || !self.control.is_recovering() {
            return;
        }
        self.output_mute.restore_after_recording();
        self.backends.set_omni_busy(false);
        self.detach_rolling();
        eprintln!("smartvoice: t={} step=reset-draft", wall_ms());
        self.session = None;
        self.session_notice = None;
        eprintln!(
            "smartvoice: t={} step=reset-dictation-live live=0",
            wall_ms()
        );
        eprintln!(
            "smartvoice: t={} step=final-abandon epoch={epoch} phase=Idle gpu=released next=begin-dictation",
            wall_ms()
        );
        log_session_summary(0, 0);
        self.control.complete_recovery(epoch);
        self.apply_deferred_omni();
    }

    pub fn arm_final_budget(&self) {
        self.backends.arm_final_budget(FINAL_PASS_TIMEOUT);
    }

    pub fn clear_final_budget(&self) {
        self.backends.clear_final_budget();
    }

    pub fn scripted_decode(&self) -> bool {
        self.scripted.is_some()
    }

    pub fn run_prepared_job(
        &mut self,
        job: WhisperJob,
        on_download: impl FnMut(u64, Option<u64>),
    ) -> Result<DictationOutcome, CoreError> {
        self.run_job(job, on_download)
    }

    fn run_job(
        &mut self,
        job: WhisperJob,
        on_download: impl FnMut(u64, Option<u64>),
    ) -> Result<DictationOutcome, CoreError> {
        if let Some(scripted) = &self.scripted {
            let transcript = scripted.transcribe(&job.chunk, &job.request)?;
            let paste_started = std::time::Instant::now();
            let out = self.commit_transcript(
                job.history_id.clone(),
                job.model_id.clone(),
                job.audio_ms(),
                transcript,
            )?;
            let decision = if out.notice.as_deref() == Some(NO_SPEECH_NOTICE) {
                "hallucination"
            } else {
                "final"
            };
            log_release(
                job.release_at,
                decision,
                job.press_ms,
                job.voiced_ms,
                job.peak_run_ms,
                job.noise_floor_db,
            );
            let paste_ms = if decision == "hallucination" {
                0
            } else {
                elapsed_ms(paste_started)
            };
            log_session_summary(elapsed_ms(job.release_at), paste_ms);
            if decision == "hallucination" {
                return Ok(out);
            }
            if let Some(report) = job.rolling_report.as_ref() {
                rolling::log_stream_vs_final(report, &out.record.transcript);
            }
            self.finish_session();
            return Ok(out);
        }
        self.backends.arm_final_budget(FINAL_PASS_TIMEOUT);
        let run = job.execute(on_download);
        job.clear_budget();
        self.finish_job(job, run)
    }

    /// Commit a whisper pass that ran without the engine mutex.
    /// A pass whose epoch was abandoned is not pasted and does not change phase.
    pub fn finish_job_epoch(
        &mut self,
        epoch: u64,
        job: WhisperJob,
        run: WhisperRun,
    ) -> Result<DictationOutcome, CoreError> {
        if epoch != self.final_epoch() {
            eprintln!(
                "smartvoice: t={} step=final-late-return epoch={epoch} current={} phase={:?}",
                wall_ms(),
                self.final_epoch(),
                self.phase()
            );
            return Ok(timeout_record(job.audio_ms()));
        }
        self.commit_epoch = Some(epoch);
        self.backend_session_finished = true;
        let result = if self.control.is_current(epoch) {
            self.finish_job(job, run)
        } else {
            Ok(timeout_record(job.audio_ms()))
        };
        self.commit_epoch = None;
        result
    }

    /// Commit a whisper pass that ran without the engine mutex.
    pub fn finish_job(
        &mut self,
        job: WhisperJob,
        run: WhisperRun,
    ) -> Result<DictationOutcome, CoreError> {
        let release_at = job.release_at;
        let audio_ms = job.audio_ms();
        let press_ms = job.press_ms;
        let voiced_ms = job.voiced_ms;
        let run_ms = job.peak_run_ms;
        let noise_floor_db = job.noise_floor_db;
        let rolling_report = job.rolling_report.clone();
        let paste_ms;
        let out = match run.report {
            Err(err) if Self::is_recognition_timeout(&err) => {
                if let Some(report) = rolling_report.as_ref() {
                    rolling::log_stream_vs_final(report, "");
                }
                log_release(
                    release_at,
                    "timeout",
                    press_ms,
                    voiced_ms,
                    run_ms,
                    noise_floor_db,
                );
                log_session_summary(elapsed_ms(release_at), 0);
                return Ok(self.recognition_timeout(audio_ms));
            }
            Err(err) => {
                log_session_summary(elapsed_ms(release_at), 0);
                self.finish_session();
                return Err(err);
            }
            Ok(DictateReport::Paste {
                transcript,
                recovered,
            }) => {
                if stream::is_hallucination_phrase(transcript.text.trim()) {
                    if let Some(report) = rolling_report.as_ref() {
                        rolling::log_stream_vs_final(report, "");
                    }
                    log_release(
                        release_at,
                        "hallucination",
                        press_ms,
                        voiced_ms,
                        run_ms,
                        noise_floor_db,
                    );
                    log_session_summary(elapsed_ms(release_at), 0);
                    return Ok(self.no_speech_outcome(audio_ms));
                }
                let paste_started = std::time::Instant::now();
                self.apply_recovered(&recovered);
                let committed =
                    self.commit_transcript(job.history_id, job.model_id, audio_ms, transcript)?;
                paste_ms = elapsed_ms(paste_started);
                committed
            }
            Ok(DictateReport::Saved {
                transcript,
                refined,
                audio_path,
                model,
                notice,
                dropped_history_ids,
            }) => {
                // An empty Saved transcript is a held recording (remote down),
                // not a whisper hallucination. Keep its notice.
                if stream::is_hallucination_phrase(transcript.trim()) {
                    log_release(
                        release_at,
                        "hallucination",
                        press_ms,
                        voiced_ms,
                        run_ms,
                        noise_floor_db,
                    );
                    log_session_summary(elapsed_ms(release_at), 0);
                    return Ok(self.no_speech_outcome(audio_ms));
                }
                let paste_started = std::time::Instant::now();
                self.claim_result()?;
                self.mark_dropped(&dropped_history_ids);
                let refined = self.punctuate_saved(&transcript, refined);
                let rec = HistoryRecord {
                    id: job.history_id,
                    mode: "voice_transcript".into(),
                    transcript,
                    refined_text: refined,
                    duration_ms: audio_ms,
                    audio_path: audio_path.map(|path| path.display().to_string()),
                    model: Some(model),
                    created_at: now_secs(),
                };
                self.kb.db().insert_history(&rec)?;
                let saved = self.attach_stream_notice(DictationOutcome {
                    record: rec,
                    injected: false,
                    notice: Some(notice),
                });
                paste_ms = elapsed_ms(paste_started);
                saved
            }
        };
        if let Some(report) = rolling_report.as_ref() {
            rolling::log_stream_vs_final(report, &out.record.transcript);
        }
        log_release(
            release_at,
            "final",
            press_ms,
            voiced_ms,
            run_ms,
            noise_floor_db,
        );
        log_session_summary(elapsed_ms(release_at), paste_ms);
        stream_trace(&format!(
            "step=final-end audio_ms={audio_ms} chars={}",
            out.record.transcript.chars().count()
        ));
        if out.notice.as_deref() != Some(RECOGNITION_TIMEOUT_NOTICE) {
            self.finish_session();
        }
        Ok(out)
    }

    pub fn request_asr_cancel(&self) {
        self.backends.cancel_asr();
    }

    fn detach_rolling(&mut self) {
        self.pending_rolling = None;
        if let Some(handle) = self.rolling.take() {
            handle.detach();
        }
    }

    fn no_speech_outcome(&mut self, duration_ms: u64) -> DictationOutcome {
        self.finish_session();
        DictationOutcome {
            record: HistoryRecord {
                id: Uuid::new_v4().to_string(),
                mode: "voice_transcript".into(),
                transcript: String::new(),
                refined_text: String::new(),
                duration_ms,
                audio_path: None,
                model: None,
                created_at: now_secs(),
            },
            injected: false,
            notice: Some(NO_SPEECH_NOTICE.to_string()),
        }
    }

    fn commit_transcript(
        &mut self,
        history_id: String,
        model_id: String,
        duration_ms: u64,
        transcript: smartvoice_asr::Transcript,
    ) -> Result<DictationOutcome, CoreError> {
        let (ctx, _) = self.hotwords_for_turn()?;
        self.commit_with_context(history_id, model_id, duration_ms, transcript, &ctx)
    }

    fn commit_with_context(
        &mut self,
        history_id: String,
        model_id: String,
        duration_ms: u64,
        transcript: smartvoice_asr::Transcript,
        ctx: &ContextSnapshot,
    ) -> Result<DictationOutcome, CoreError> {
        let raw = transcript.text.trim().to_string();
        if stream::is_hallucination_phrase(&raw) {
            return Ok(self.no_speech_outcome(duration_ms));
        }
        let outcome = self.kb.retrieve(
            &smartvoice_kb::Transcript {
                text: raw.clone(),
                detected_language: transcript.detected_language.clone().filter(|l| l != "auto").or_else(|| self.settings.language.clone()),
                token_conf: Vec::new(),
            },
            ctx,
        )?;
        let mut text = if raw.is_empty() {
            String::new()
        } else {
            apply_rewrite(&raw, &outcome.rewrite)
        };
        text = self.punctuate(text, transcript.detected_language.as_deref());
        if self.polish_this_turn() && !text.is_empty() {
            text = self.polish_or_keep(&text, &outcome);
        }
        self.claim_result()?;
        let password = matches!(self.injector.probe_focus(), Ok(FocusKind::Password));
        let injected = if text.is_empty() || password {
            false
        } else {
            self.injector.insert_text(&text).is_ok()
        };
        let applied: Vec<String> = outcome
            .log
            .iter()
            .filter(|row| row.action == "rewrite")
            .map(|row| row.card_id.clone())
            .collect();
        if !applied.is_empty() {
            let _ = self.kb.record_applied(&applied);
        }
        let rec = HistoryRecord {
            id: history_id,
            mode: "voice_transcript".into(),
            transcript: raw,
            refined_text: text,
            duration_ms,
            audio_path: None,
            model: Some(model_id),
            created_at: now_secs(),
        };
        self.kb.db().insert_history(&rec)?;
        let mut log = outcome.log;
        for row in &mut log {
            row.history_id = rec.id.clone();
        }
        self.kb.insert_retrieval_log(&log)?;
        Ok(self.attach_stream_notice(DictationOutcome {
            record: rec,
            injected,
            notice: None,
        }))
    }

    fn stop_capture_ms(&mut self) -> u64 {
        self.capture_mut()
            .stop_detailed()
            .map(|stopped| stopped.duration_ms)
            .unwrap_or(0)
    }

    fn recognition_timeout(&mut self, duration_ms: u64) -> DictationOutcome {
        self.finish_session();
        timeout_record(duration_ms)
    }

    pub fn transcribe_chunk(
        &mut self,
        chunk: AudioChunk,
        on_download: impl FnMut(u64, Option<u64>),
    ) -> Result<DictationOutcome, CoreError> {
        let (ctx, hotwords) = self.hotwords_for_turn()?;
        let request = AsrRequest {
            language_hint: resolve_language_hint(self.settings.language.as_deref()),
            hotwords: hotwords.surfaces.clone(),
            initial_prompt: build_initial_prompt(
                self.settings.language.as_deref(),
                &hotwords.prompt_suffix,
            ),
        };
        if !hotwords.surfaces.is_empty() {
            eprintln!(
                "smartvoice: initial_prompt={}",
                request.initial_prompt.as_deref().unwrap_or("")
            );
        }
        self.last_asr = Some(request.clone());
        let history_id = Uuid::new_v4().to_string();
        let model_id = self.model_id_for_turn();
        let transcript = if let Some(scripted) = &self.scripted {
            scripted.transcribe(&chunk, &request)?
        } else {
            let mut on_download = on_download;
            match self.backends.dictate(
                &chunk,
                &request,
                &model_id,
                &self.model_search(),
                &mut on_download,
                &history_id,
            )? {
                DictateReport::Paste {
                    transcript,
                    recovered,
                } => {
                    if stream::is_hallucination_phrase(transcript.text.trim()) {
                        return Ok(self.no_speech_outcome(chunk.duration_ms()));
                    }
                    self.apply_recovered(&recovered);
                    transcript
                }
                DictateReport::Saved {
                    transcript,
                    refined,
                    audio_path,
                    model,
                    notice,
                    dropped_history_ids,
                } => {
                    if stream::is_hallucination_phrase(transcript.trim()) {
                        return Ok(self.no_speech_outcome(chunk.duration_ms()));
                    }
                    self.mark_dropped(&dropped_history_ids);
                    let refined = self.punctuate_saved(&transcript, refined);
                    let rec = HistoryRecord {
                        id: history_id,
                        mode: "voice_transcript".into(),
                        transcript,
                        refined_text: refined,
                        duration_ms: chunk.duration_ms(),
                        audio_path: audio_path.map(|path| path.display().to_string()),
                        model: Some(model),
                        created_at: now_secs(),
                    };
                    self.kb.db().insert_history(&rec)?;
                    return Ok(self.attach_stream_notice(DictationOutcome {
                        record: rec,
                        injected: false,
                        notice: Some(notice),
                    }));
                }
            }
        };
        self.commit_with_context(history_id, model_id, chunk.duration_ms(), transcript, &ctx)
    }

    fn is_recognition_timeout(err: &CoreError) -> bool {
        err.to_string().contains("识别超时")
    }

    fn log_final_start(wait_ms: u64, audio_ms: u64, drafts_dropped: u64) {
        if !rolling::stream_log_enabled() {
            return;
        }
        eprintln!(
        "smartvoice: final start wait_ms={wait_ms} audio_ms={audio_ms} drafts_dropped={drafts_dropped}"
    );
    }

    /// True when the local sglang-omni child is up and its HTTP health passed.
    fn native_sidecar_ready(&self) -> bool {
        self.settings.local_omni_enabled && self.backends.omni_native_ready()
    }

    fn arm_session(&mut self) {
        self.backend_session_finished = false;
        let kind = self.backends.asr_kind();
        let search = self.model_search();
        let whisper_ready = ggml_present(&self.settings.model_id, &search)
            || ggml_present(&self.settings.fallback_model, &search);
        let omni_requested = self.settings.local_omni_enabled && kind == BackendKind::MlxSidecar;
        let (mode, notice) = if kind == BackendKind::SherpaOnnx {
            (
                if !self.settings.streaming_asr {
                    StreamMode::Batch
                } else if self.settings.model_id == smartvoice_asr::sherpa::NEMOTRON {
                    StreamMode::Native
                } else {
                    StreamMode::Rolling
                },
                None,
            )
        } else {
            negotiate_local_omni(
                self.settings.streaming_asr,
                kind,
                omni_requested,
                self.native_sidecar_ready(),
                whisper_ready,
            )
        };
        stream_trace(&format!("step=session-arm mode={mode:?}"));
        self.session_model_id = self.settings.model_id.clone();
        self.session_polish = self.wants_end_polish();
        self.session_notice = notice;
        let mut session = StreamSession::new(mode);
        let _ = session.start();
        self.session = Some(session);
        self.set_session_live(true);
        self.backends.set_dictation_live(true);
        self.backends.set_omni_busy(true);
        self.backends.touch_omni_activity();
    }

    /// Draft worker for Rolling. Scripted presses and non-ggml files stay on the final pass only.
    fn start_rolling(&mut self) {
        self.configure_devices();
        let mode = self.session.as_ref().map(StreamSession::mode);
        let sherpa = self.backends.asr_kind() == BackendKind::SherpaOnnx;
        if (mode != Some(StreamMode::Rolling) && !(sherpa && mode == Some(StreamMode::Native)))
            || self.scripted.is_some()
        {
            return;
        }
        let cfg = StreamConfig {
            language: resolve_language_hint(self.settings.language.as_deref()),
            hotwords: self.session_hotwords.surfaces.clone(),
            prompt_suffix: self.session_hotwords.prompt_suffix.clone(),
            hop_ms: self.settings.stream_hop_ms.max(1),
            window_ms: self.settings.stream_window_ms.max(1),
            lookback_ms: self.settings.stream_lookback_ms,
            min_speech_ms: self.settings.stream_min_speech_ms,
        };
        let opened = if sherpa {
            self.backends.open_native_stream(cfg)
        } else {
            let Some(pick) = rolling::pick_draft_model(
                &self.settings.stream_draft_model,
                &self.session_model_id,
                &self.model_search(),
            ) else {
                return;
            };
            if pick.used_main && self.session_notice.is_none() {
                self.session_notice = Some(rolling::DRAFT_MAIN_NOTICE);
            }
            self.backends
                .open_rolling(&pick.path, &pick.model_name, cfg, false)
        };
        let stream = match opened {
            Ok(stream) => stream,
            Err(err) => {
                eprintln!("smartvoice: draft not started ({err})");
                return;
            }
        };
        let prompt = build_initial_prompt(
            self.settings.language.as_deref(),
            &self.session_hotwords.prompt_suffix,
        )
        .unwrap_or_default();
        let confirm = u8::try_from(self.settings.stream_revision_confirm).unwrap_or(u8::MAX);
        let view = self.capture_mut().view();
        self.pending_rolling = Some(rolling::RollingLaunch {
            view,
            stream,
            prompt,
            confirm,
            lookback_ms: u64::from(self.settings.stream_lookback_ms),
            revision_enabled: self.settings.stream_revision_enabled,
            session_id: Uuid::new_v4().to_string(),
        });
    }

    fn launch_rolling(&mut self) {
        if let Some(launch) = self.pending_rolling.take() {
            self.rolling = Some(rolling::spawn_rolling(launch));
        }
    }

    fn claim_result(&self) -> Result<(), CoreError> {
        if let Some(epoch) = self.commit_epoch {
            if !self.control.claim_completion(epoch) {
                return Err(CoreError::Message(RECOGNITION_TIMEOUT_NOTICE.into()));
            }
        }
        Ok(())
    }

    fn finish_session(&mut self) {
        self.output_mute.restore_after_recording();
        self.set_session_live(false);
        if !self.backend_session_finished {
            self.backends.set_dictation_live(false);
        }
        self.backends.set_omni_busy(false);
        self.backends.touch_omni_activity();
        self.session = None;
        self.session_notice = None;
        if !self.preparing_release {
            self.set_phase(DictationPhase::Idle);
        }
        // Model id still waits for the next press. The omni process does not.
        self.apply_deferred_omni();
    }

    fn kick_asr_warmup(&self) {
        self.configure_devices();
        if !self.settings.asr_warmup {
            return;
        }
        if self.backends.asr_kind() != BackendKind::WhisperInproc
            && self.backends.asr_kind() != BackendKind::MlxSidecar
        {
            return;
        }
        let search = self.model_search();
        self.backends.kick_asr_warmup(&search);
        if !self.settings.streaming_asr {
            return;
        }
        // Spawn only. `whisper_init` for the draft runs on smartvoice-draft-warmup,
        // not under the engine mutex and not on the first partial.
        if let Some(pick) = rolling::pick_draft_model(
            &self.settings.stream_draft_model,
            &self.settings.model_id,
            &search,
        ) {
            self.backends.kick_draft_warmup(&pick.path);
        }
    }

    fn flush_deferred_profile(&mut self) {
        if !self.profile_dirty && !self.omni_deferred {
            return;
        }
        if self.profile_dirty {
            let search = self.model_search();
            match self.backends.apply_profile(&self.profile(), &search) {
                Ok(()) => self.profile_dirty = false,
                Err(err) => {
                    eprintln!("smartvoice: deferred profile apply failed ({err})");
                    self.profile_dirty = false;
                }
            }
        }
        self.apply_deferred_omni();
    }

    /// The child still matches the switch from before the press.
    /// Settings already hold the new value.
    fn apply_deferred_omni(&mut self) {
        if !self.omni_deferred || self.session_live() {
            return;
        }
        self.omni_deferred = false;
        let mut previous = self.settings.clone();
        previous.local_omni_enabled = !self.settings.local_omni_enabled;
        self.reconcile_omni(&previous);
    }

    /// Start or stop the local omni child to match settings.
    ///
    /// A live press only records the change. The child moves when the press ends.
    fn reconcile_omni(&mut self, previous: &AppSettings) {
        if self.session_live() {
            return;
        }
        if previous.local_omni_enabled && !self.settings.local_omni_enabled {
            self.backends.stop_omni();
        }
        if !previous.local_omni_enabled && self.settings.local_omni_enabled {
            let id = self.settings.local_omni_model.clone();
            if let Err(err) = self.launch_omni(&id) {
                eprintln!("smartvoice: sglang-omni 未启动（{err}）");
            }
        }
    }

    /// Auto follows the catalog table. An explicit cpu/gpu choice wins.
    /// Set before any context is created so a CPU model never takes the GPU permit.
    fn configure_devices(&self) {
        self.backends
            .set_final_device(self.device_is_gpu(&self.settings.model_id));
        self.backends
            .set_draft_device(self.device_is_gpu(&self.settings.stream_draft_model));
    }

    fn device_is_gpu(&self, model_id: &str) -> bool {
        let choice = self
            .settings
            .model_devices
            .get(model_id)
            .map(String::as_str);
        smartvoice_asr::resolve_model_device(model_id, choice) == "gpu"
    }

    fn model_id_for_turn(&self) -> String {
        if self.session_live() {
            self.session_model_id.clone()
        } else {
            self.settings.model_id.clone()
        }
    }

    fn wants_end_polish(&self) -> bool {
        self.settings.llm_enabled && self.settings.polish_mode != "off"
    }

    fn polish_this_turn(&self) -> bool {
        if self.session_live() {
            self.session_polish
        } else {
            self.wants_end_polish()
        }
    }

    /// Batch fallback notice fills an empty slot. An unreachable-backend warning stays.
    fn attach_stream_notice(&self, mut outcome: DictationOutcome) -> DictationOutcome {
        if self.session_live() && outcome.notice.is_none() {
            if let Some(text) = self.session_notice {
                outcome.notice = Some(text.to_string());
            }
        }
        outcome
    }

    fn punctuate_saved(&mut self, raw: &str, refined: String) -> String {
        // A held recording can contain a status message in the refined field.
        if !raw.is_empty() && raw == refined {
            self.punctuate(refined, None)
        } else {
            refined
        }
    }

    fn apply_recovered(&mut self, items: &[smartvoice_backend::RecoveredAudio]) {
        for item in items {
            let refined = self.punctuate(item.transcript.clone(), None);
            let _ = self.kb.db().update_history_body(
                &item.history_id,
                &item.transcript,
                &refined,
                &item.model,
            );
        }
    }

    fn mark_dropped(&mut self, history_ids: &[String]) {
        for id in history_ids {
            let _ = self.kb.db().update_history_body(
                id,
                "",
                "队列已满，最早的一段录音已移除",
                "pending",
            );
        }
    }

    fn absorb_secret(&self, slot: &mut Option<String>, account: &str) -> Result<(), CoreError> {
        let Some(value) = slot.take() else {
            return Ok(());
        };
        let result = if value.is_empty() {
            self.secrets.delete(account)
        } else {
            self.secrets.set(account, &value)
        };
        if result.is_ok() {
            let cached = if value.is_empty() { None } else { Some(value) };
            self.remember_secret(account, cached);
        }
        result.map_err(|err| CoreError::Storage(smartvoice_storage::StorageError::Io(err)))
    }

    fn profile(&self) -> BackendProfile {
        let asr_kind =
            BackendKind::parse(&self.settings.asr_backend).unwrap_or(BackendKind::WhisperInproc);
        let llm_kind =
            BackendKind::parse(&self.settings.llm_backend).unwrap_or(BackendKind::Ollama);
        let remote_model = if self.settings.asr_remote_model.trim().is_empty() {
            self.settings.model_id.clone()
        } else {
            self.settings.asr_remote_model.clone()
        };
        BackendProfile {
            asr_kind,
            asr_model: self.settings.model_id.clone(),
            asr_endpoint: self.settings.asr_endpoint.clone(),
            asr_remote_model: remote_model,
            asr_api_key: self.secrets.get(ASR_KEY_ACCOUNT).ok().flatten(),
            allow_cloud_audio_upload: self.settings.allow_cloud_audio_upload,
            fallback_policy: FallbackPolicy::parse(&self.settings.fallback_policy),
            fallback_model: self.settings.fallback_model.clone(),
            pending_max_items: self.settings.pending_max_items.max(1) as usize,
            pending_dir: self.paths.data_dir.join("pending"),
            llm_enabled: self.settings.llm_enabled,
            llm_kind,
            llm_endpoint: self.settings.llm_base_url.clone(),
            llm_model: self.settings.llm_model.clone(),
            llm_api_key: self.secrets.get(LLM_KEY_ACCOUNT).ok().flatten(),
            llm_timeout: Duration::from_secs(self.settings.polish_timeout_secs.clamp(1, 10)),
            llm_temperature: self.settings.polish_temperature.clamp(0.0, 1.5),
            fallback_backend: None,
        }
    }

    fn hotwords_for_turn(&mut self) -> Result<(ContextSnapshot, HotwordSet), CoreError> {
        if self.session_live() {
            Ok((self.session_ctx.clone(), self.session_hotwords.clone()))
        } else {
            let ctx = self.current_context();
            let hotwords = self.kb.select_hotwords(&ctx)?;
            Ok((ctx, hotwords))
        }
    }

    fn current_context(&self) -> ContextSnapshot {
        ContextSnapshot {
            cloud_llm: self.settings.llm_enabled && llm_is_cloud(&self.settings.llm_base_url),
            allow_retrieval: !matches!(self.injector.probe_focus(), Ok(FocusKind::Password)),
            ..ContextSnapshot::default()
        }
    }

    fn polish_or_keep(&self, rewritten: &str, outcome: &RetrievalOutcome) -> String {
        if !self.session_live() {
            self.backends.sync_llm(
                self.settings.llm_enabled,
                &self.settings.llm_base_url,
                &self.settings.llm_model,
            );
        }
        let req = PolishRequest {
            transcript: rewritten.to_string(),
            entity_cards: outcome.inject_cards.clone(),
            system_prompt: polish_system(&outcome.prompt_block),
            extra_context: None,
        };
        match self.backends.polish(&req) {
            Ok(resp) => validate_polish(rewritten, &resp.text, &outcome.inject_cards),
            Err(err) => {
                eprintln!("smartvoice: llm polish skipped ({err})");
                rewritten.to_string()
            }
        }
    }

    pub fn backend_statuses(&self, role: Option<Role>) -> Vec<BackendStatus> {
        self.backends.statuses(role)
    }

    pub fn set_backend_listener(&self, listener: StatusListener) {
        self.backends.set_listener(listener);
    }

    pub fn set_omni_listener(&self, listener: OmniListener) {
        self.backends.set_omni_listener(listener);
    }

    pub fn publish_backend_status(&self) {
        self.backends.refresh_initial(&self.model_search());
    }

    pub fn wants_backend_poll(&self) -> bool {
        self.backends.wants_health_poll()
    }

    /// Probe a user-supplied backend. Recovered text is written to history and not pasted.
    pub fn poll_asr(&mut self) {
        let recovered = self.backends.poll_remote(&self.model_search());
        self.apply_recovered(&recovered);
    }

    pub fn backend_test_connection(
        &self,
        kind: BackendKind,
        endpoint: &str,
        api_key: Option<&str>,
        model: &str,
        allow_cloud: bool,
    ) -> TestReport {
        let account = if kind == BackendKind::Ollama {
            LLM_KEY_ACCOUNT
        } else {
            ASR_KEY_ACCOUNT
        };
        let stored = self.secrets.get(account).ok().flatten();
        let key = match api_key {
            Some(value) if !value.is_empty() => Some(value),
            _ => stored.as_deref(),
        };
        if kind == BackendKind::Ollama {
            self.backends.test_llm_connection(endpoint, key, model)
        } else {
            self.backends
                .test_connection(kind, endpoint, key, model, allow_cloud)
        }
    }

    pub fn backend_fallback_decide(
        &mut self,
        role: Role,
        decision: FallbackDecision,
        remember: bool,
    ) -> Result<FallbackDecideReport, CoreError> {
        let effects =
            self.backends
                .fallback_decide(role, decision, remember, &self.model_search())?;
        self.apply_recovered(&effects.recovered);
        self.settings.fallback_policy = effects.report.policy.as_str().to_string();
        self.settings.save(&self.paths.settings_path)?;
        let _ = self.settings_view();
        Ok(effects.report)
    }

    pub fn backend_prepare(&self, role: Role) -> Result<(), CoreError> {
        if self.session_live() {
            return Ok(());
        }
        self.backends
            .prepare(role, &self.model_search())
            .map_err(Into::into)
    }

    pub fn backend_unload(&self, role: Role) -> Result<(), CoreError> {
        if self.session_live() {
            return Ok(());
        }
        self.backends.unload(role).map_err(Into::into)
    }

    pub fn backend_retry_now(&self, role: Role) -> Result<(), CoreError> {
        self.backends
            .retry_now(role, &self.model_search())
            .map_err(Into::into)
    }

    /// Persists a B1 backend choice. Unsupported kinds leave settings unchanged.
    /// `api_key` is intentionally not a parameter: B1 does not store secrets.
    pub fn backend_switch(
        &mut self,
        role: Role,
        kind: BackendKind,
        model: String,
        endpoint: Option<String>,
    ) -> Result<BackendStatus, CoreError> {
        if role == Role::Asr
            && (kind == BackendKind::SherpaOnnx
                || (self.settings.asr_backend == "sherpa_onnx"
                    && kind == BackendKind::WhisperInproc))
        {
            let spec = smartvoice_asr::find_model(&model)
                .ok_or_else(|| CoreError::Message(format!("找不到模型 {model}")))?;
            if (kind == BackendKind::SherpaOnnx) != (spec.engine.as_deref() == Some("sherpa-onnx"))
                || (kind == BackendKind::WhisperInproc && spec.family != "whisper.cpp")
            {
                return Err(CoreError::Message("所选模型与后端不匹配".into()));
            }
            self.start_model(&model)?;
            return self
                .backends
                .statuses(Some(role))
                .into_iter()
                .next()
                .ok_or_else(|| CoreError::Message("后端状态缺失".into()));
        }
        if self.session_live() {
            match role {
                Role::Asr => {
                    self.settings.model_id = model;
                    self.settings.asr_backend = kind.as_str().to_string();
                    if let Some(endpoint) = endpoint {
                        if kind.is_user_url() {
                            self.settings.asr_endpoint = endpoint;
                        }
                    }
                }
                Role::Llm => {
                    self.settings.llm_model = model;
                    self.settings.llm_backend = kind.as_str().to_string();
                    if let Some(endpoint) = endpoint {
                        self.settings.llm_base_url = endpoint;
                    }
                }
            }
            self.profile_dirty = true;
            self.settings.save(&self.paths.settings_path)?;
            let _ = self.settings_view();
            return self
                .backends
                .statuses(Some(role))
                .into_iter()
                .next()
                .ok_or_else(|| CoreError::Message("后端状态缺失".into()));
        }
        let status = self.backends.switch(
            role,
            kind,
            &model,
            endpoint.as_deref(),
            &self.model_search(),
        )?;
        match role {
            Role::Asr => self.settings.model_id = model,
            Role::Llm => {
                self.settings.llm_model = model;
                if let Some(endpoint) = endpoint {
                    self.settings.llm_base_url = endpoint;
                }
            }
        }
        self.settings.save(&self.paths.settings_path)?;
        let _ = self.settings_view();
        Ok(status)
    }

    pub fn transcribe_wav(
        &mut self,
        path: &Path,
        on_download: impl FnMut(u64, Option<u64>),
    ) -> Result<DictationOutcome, CoreError> {
        let chunk = smartvoice_audio::load_wav(path)?;
        self.transcribe_chunk(chunk, on_download)
    }
}

/// Filesystem model status from a settings snapshot. Does not take the engine
/// mutex or the whisper slot.
/// Host info from the settings snapshot. Does not take the engine mutex.
pub fn host_info_for(settings: &AppSettings, platform_dir: &Path) -> smartvoice_backend::HostInfo {
    let mut search = ModelSearch::from_env(settings.models_dir.as_deref());
    if search.env_dir.is_none() {
        search.platform_dir = platform_dir.to_path_buf();
    }
    smartvoice_backend::host_info(&search.download_dir())
}

pub fn model_status_for(
    settings: &AppSettings,
    platform_dir: &Path,
) -> Result<ModelStatus, CoreError> {
    let mut search = ModelSearch::from_env(settings.models_dir.as_deref());
    if search.env_dir.is_none() {
        search.platform_dir = platform_dir.to_path_buf();
    }
    Ok(status_for(&settings.model_id, &search)?)
}

impl From<smartvoice_backend::BackendError> for CoreError {
    fn from(err: smartvoice_backend::BackendError) -> Self {
        match err {
            smartvoice_backend::BackendError::Asr(err) => CoreError::Asr(err),
            smartvoice_backend::BackendError::Llm(err) => {
                CoreError::Asr(smartvoice_asr::AsrError::Inference(err.to_string()))
            }
            smartvoice_backend::BackendError::Failed {
                message_zh, detail, ..
            } => CoreError::Asr(smartvoice_asr::AsrError::Inference(format!(
                "{message_zh} {detail}"
            ))),
        }
    }
}

fn release_decision(duration_ms: u64, saw_speech: bool, preview: &str) -> Option<&'static str> {
    if let Some(reason) = stream::discard_reason(duration_ms, saw_speech) {
        return Some(match reason {
            stream::DiscardReason::TooShort => "short-press",
            stream::DiscardReason::NoSpeech => "no-speech",
        });
    }
    if stream::is_hallucination_phrase(preview) {
        return Some("hallucination");
    }
    None
}

fn timeout_record(duration_ms: u64) -> DictationOutcome {
    DictationOutcome {
        record: HistoryRecord {
            id: Uuid::new_v4().to_string(),
            mode: "voice_transcript".into(),
            transcript: String::new(),
            refined_text: String::new(),
            duration_ms,
            audio_path: None,
            model: None,
            created_at: now_secs(),
        },
        injected: false,
        notice: Some(RECOGNITION_TIMEOUT_NOTICE.to_string()),
    }
}

fn wall_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0)
}

fn log_release(
    release_at: std::time::Instant,
    decision: &str,
    press_ms: u64,
    voiced_ms: u32,
    run_ms: u32,
    noise_floor_db: i32,
) {
    if !rolling::stream_log_enabled() {
        return;
    }
    eprintln!(
        "smartvoice: t={} release press_ms={press_ms} voiced_ms={voiced_ms} run_ms={run_ms} noise_floor={noise_floor_db} decision={decision} release_to_outcome_ms={}",
        wall_ms(),
        elapsed_ms(release_at)
    );
}

fn elapsed_ms(start: std::time::Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn log_session_summary(release_to_outcome_ms: u64, paste_ms: u64) {
    if !rolling::stream_log_enabled() {
        return;
    }
    let timing = smartvoice_asr::decode_timing();
    eprintln!(
        "smartvoice: t={} step=session-timing permit_wait_ms={} draft_ms={} final_ms={} paste_ms={paste_ms} release_to_outcome_ms={release_to_outcome_ms}",
        wall_ms(),
        timing.permit_wait_ms,
        timing.draft_ms,
        timing.final_ms
    );
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Compatibility wrapper used by older call sites / tests.
pub struct Session {
    pub capture: AudioCapture,
    pub hotkeys: HotkeyWatcher,
}

impl Session {
    pub fn new() -> Self {
        Self {
            capture: AudioCapture::new(),
            hotkeys: HotkeyWatcher::new(),
        }
    }

    pub fn begin_dictation(&mut self) -> Result<(), CoreError> {
        self.capture.start().or_else(|e| {
            // Headless CI: allow empty capture.
            if matches!(e, smartvoice_audio::AudioError::NoInputDevice) {
                Ok(())
            } else {
                Err(e.into())
            }
        })
    }

    pub fn finish_dictation(&mut self, _action: HotkeyAction) -> Result<String, CoreError> {
        if self.capture.is_running() {
            let _ = self.capture.stop()?;
        }
        Ok(String::new())
    }
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smartvoice_asr::resolve_initial_prompt;
    use smartvoice_backend::SecretStore;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{mpsc, Arc};
    use std::time::{Duration, Instant};

    #[test]
    fn old_watchdog_does_not_reset_a_new_recording() {
        let control = SessionControl::shared();
        control.claim_recording_if_idle().unwrap();
        let old = control.epoch();
        control.set_phase(DictationPhase::Idle);
        control.claim_recording_if_idle().unwrap();
        assert!(reset_abandoned_session_for(&control, old).is_none());
        assert_eq!(control.phase(), DictationPhase::Recording);
        assert!(control.is_live());
    }

    #[test]
    fn release_is_claimed_once_and_recovery_blocks_new_capture() {
        let control = SessionControl::shared();
        let capture = AudioCapture::new();
        capture.set_running_for_test(true);
        control.claim_recording_if_idle().unwrap();
        let epoch = control.claim_release(&capture.view()).unwrap();
        assert!(!capture.is_running());
        assert!(control.claim_release(&capture.view()).is_none());
        let abandoned = reset_abandoned_session_for(&control, epoch).unwrap();
        assert!(control.claim_recording_if_idle().is_err());
        assert!(!control.complete_recovery(epoch));
        assert!(control.complete_recovery(abandoned.epoch));
        control.claim_recording_if_idle().unwrap();
        let next = control.epoch();
        assert_ne!(epoch, next);
        assert!(!control.claim_completion(epoch));
    }

    #[test]
    fn completion_and_watchdog_have_a_single_winner() {
        let control = SessionControl::shared();
        control.claim_recording_if_idle().unwrap();
        let epoch = control.claim_release(&AudioCapture::new().view()).unwrap();
        assert!(control.claim_completion(epoch));
        assert!(reset_abandoned_session_for(&control, epoch).is_none());
        assert!(!control.claim_completion(epoch));
    }

    #[test]
    fn recording_event_cannot_overwrite_a_claimed_release() {
        let control = SessionControl::shared();
        control.claim_recording_if_idle().unwrap();
        let epoch = control.claim_release(&AudioCapture::new().view()).unwrap();
        let mut published = false;
        control.with_epoch(epoch, &DictationPhase::Recording, || published = true);
        assert!(!published);
        control.with_epoch(epoch, &DictationPhase::Transcribing, || published = true);
        assert!(published);
    }

    #[test]
    fn stop_does_not_wait_for_a_busy_engine() {
        let mut engine = scripted(unique_paths(), "next");
        engine.settings.asr_warmup = false;
        arm_take(&mut engine, &speech_clip(400), |_, _, _, _, _| {
            String::new()
        });
        let control = engine.session_control();
        let capture = engine.capture_handle();
        let locked = Arc::new(EngineLock::new(engine));
        let held = locked.lock_traced("test-held");
        let worker = Arc::clone(&locked);
        let (tx, rx) = mpsc::channel();
        let epoch = control
            .claim_release(&capture.lock().unwrap().view())
            .unwrap();
        let thread = std::thread::spawn(move || {
            tx.send(worker.prepare_release(epoch).is_err()).ok();
        });
        let result = rx.recv_timeout(Duration::from_millis(500));
        assert!(!capture.lock().unwrap().is_running());
        let abandoned = reset_abandoned_session_for(&control, epoch).unwrap();
        stop_without_engine_lock(&control, &capture, abandoned.epoch).unwrap();
        assert!(control.claim_recording_if_idle().is_err());
        assert!(!capture.lock().unwrap().is_running());
        drop(held);
        thread.join().unwrap();
        assert!(result.unwrap(), "release waited behind Engine");
        let mut engine = locked.lock_traced("test-recovered");
        engine.backends.abandon_stuck_asr();
        engine.backends.set_dictation_live(false);
        engine.finish_abandon(abandoned.epoch);
        arm_take(&mut engine, &speech_clip(400), |_, _, _, _, _| {
            String::new()
        });
        drop(engine);
        let next = control
            .claim_release(&capture.lock().unwrap().view())
            .unwrap();
        let job = match locked.prepare_release(next).unwrap() {
            Drafted::Ready(job) => job,
            _ => panic!("recovered speech was discarded"),
        };
        let out = locked
            .lock_traced("test-recovered-release")
            .run_prepared_job(job, |_, _| {})
            .unwrap();
        assert_eq!(out.record.transcript, "next");
        assert_eq!(control.phase(), DictationPhase::Idle);
        assert!(!capture.lock().unwrap().is_running());
    }

    #[test]
    fn slow_backend_poll_leaves_engine_available_for_release() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        struct Server {
            release: Option<mpsc::Sender<()>>,
            worker: Option<std::thread::JoinHandle<()>>,
        }
        impl Drop for Server {
            fn drop(&mut self) {
                self.release.take().unwrap().send(()).ok();
                self.worker.take().unwrap().join().unwrap();
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let _server = Server {
            release: Some(release_tx),
            worker: Some(std::thread::spawn(move || {
                listener.set_nonblocking(true).unwrap();
                for request in 0..2 {
                    let until = Instant::now() + Duration::from_secs(5);
                    let mut stream = loop {
                        match listener.accept() {
                            Ok((stream, _)) => break stream,
                            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                                if Instant::now() >= until {
                                    return;
                                }
                                std::thread::sleep(Duration::from_millis(5));
                            }
                            Err(err) => panic!("accept: {err}"),
                        }
                    };
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut request_buf = [0; 4096];
                    let _ = stream.read(&mut request_buf);
                    if request == 1 {
                        entered_tx.send(()).ok();
                        let _ = release_rx.recv_timeout(Duration::from_secs(5));
                    }
                    let response: &[u8] = if request == 0 {
                        b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\n\r\nunavailable"
                    } else {
                        b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"state\":\"ready\",\"model\":\"test\"}"
                    };
                    let _ = stream.write_all(response);
                }
            })),
        };
        let mut engine = scripted(unique_paths(), "next");
        let mut profile = engine.profile();
        profile.asr_kind = BackendKind::LanServer;
        profile.asr_endpoint = endpoint;
        profile.asr_remote_model = "test".into();
        profile.asr_api_key = Some("local-test-token".into());
        engine
            .backends
            .apply_profile(&profile, &engine.model_search())
            .unwrap();
        arm_take(&mut engine, &speech_clip(400), |_, _, _, _, _| {
            String::new()
        });
        let control = engine.session_control();
        let capture = engine.capture_handle();
        let backends = engine.backend_handle();
        let locked = EngineLock::new(engine);
        let poll = locked.lock_traced("test-poll-snapshot").backend_poll_job();
        let worker = std::thread::spawn(move || poll.execute());
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        // The HTTP response is still blocked, but both manager and Engine respond.
        assert_eq!(backends.statuses(None).len(), 2);
        let epoch = control
            .claim_release(&capture.lock().unwrap().view())
            .unwrap();
        assert!(!capture.lock().unwrap().is_running());
        assert!(matches!(
            locked.prepare_release(epoch).unwrap(),
            Drafted::Ready(_)
        ));
        // Switching profiles while A is waiting must not let A mark B ready.
        profile.asr_kind = BackendKind::WhisperInproc;
        profile.asr_model = "missing-poll-generation-test".into();
        let search = locked.lock_traced("test-poll-search").model_search();
        backends.apply_profile(&profile, &search).unwrap();
        let expected = backends.statuses(Some(Role::Asr)).remove(0);
        drop(_server);
        let result = worker.join().unwrap();
        assert!(result.0.is_empty());
        let after = backends.statuses(Some(Role::Asr)).remove(0);
        assert_eq!(after.state, expected.state);
        assert_eq!(after.seq, expected.seq);
        locked
            .lock_traced("test-poll-apply")
            .apply_backend_poll(&result);
    }

    #[test]
    fn release_metadata_stays_transcribing_until_backend_cleanup_finishes() {
        let mut engine = scripted(unique_paths(), "unused");
        engine.control.claim_recording_if_idle().unwrap();
        let epoch = engine
            .control
            .claim_release(&engine.capture_mut().view())
            .unwrap();
        engine.backend_session_finished = true;
        engine.preparing_release = true;
        engine.no_speech_outcome(0);
        assert_eq!(engine.phase(), DictationPhase::Transcribing);
        assert!(reset_abandoned_session_for(&engine.control, epoch).is_some());
    }

    #[test]
    fn timeout_recovery_allows_next_release_before_old_result_returns() {
        let mut engine = scripted(unique_paths(), "下一句");
        arm_take(&mut engine, &speech_clip(400), |_, _, _, _, _| {
            String::new()
        });
        let control = engine.session_control();
        let capture = engine.capture_handle();
        let old_epoch = control
            .claim_release(&capture.lock().unwrap().view())
            .unwrap();
        let locked = EngineLock::new(engine);
        assert!(matches!(
            locked.prepare_release(old_epoch).unwrap(),
            Drafted::Ready(_)
        ));
        let (old_job, old_run) = late_paste(&locked.lock_traced("test-job"), "old result");
        let (release_tx, release_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let old_worker = std::thread::spawn(move || {
            if release_rx.recv().is_ok() {
                done_tx.send((old_job, old_run)).ok();
            }
        });
        let abandoned = reset_abandoned_session_for(&control, old_epoch).unwrap();
        assert!(control.claim_recording_if_idle().is_err());
        stop_without_engine_lock(&control, &capture, abandoned.epoch).unwrap();
        let backends = locked.lock_traced("test-backend").backend_handle();
        backends.abandon_stuck_asr();
        backends.set_dictation_live(false);
        locked
            .lock_traced("test-recovery")
            .finish_abandon(abandoned.epoch);
        assert!(!control.is_recovering());
        {
            let mut engine = locked.lock_traced("test-next-press");
            arm_take(&mut engine, &speech_clip(400), |_, _, _, _, _| {
                String::new()
            });
        }
        let epoch = control
            .claim_release(&capture.lock().unwrap().view())
            .unwrap();
        let job = match locked.prepare_release(epoch).unwrap() {
            Drafted::Ready(job) => job,
            _ => panic!("next speech discarded"),
        };
        let out = locked
            .lock_traced("test-next-finish")
            .run_prepared_job(job, |_, _| {})
            .unwrap();
        assert_eq!(out.record.transcript, "下一句");
        assert_eq!(control.phase(), DictationPhase::Idle);
        assert!(!capture.lock().unwrap().is_running());
        assert!(done_rx.try_recv().is_err());
        release_tx.send(()).unwrap();
        let (job, run) = done_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let mut engine = locked.lock_traced("test-late-result");
        let stale = engine.finish_job_epoch(old_epoch, job, run).unwrap();
        assert!(!stale.injected);
        assert_eq!(control.phase(), DictationPhase::Idle);
        assert!(engine
            .list_history(10)
            .unwrap()
            .iter()
            .all(|row| row.transcript != "old result"));
        old_worker.join().unwrap();
    }

    #[test]
    fn expired_release_cannot_stop_the_next_capture() {
        let mut engine = scripted(unique_paths(), "next");
        arm_take(&mut engine, &speech_clip(400), |_, _, _, _, _| {
            String::new()
        });
        let capture = engine.capture_handle();
        let old = engine
            .control
            .claim_release(&capture.lock().unwrap().view())
            .unwrap();
        let abandoned = reset_abandoned_session_for(&engine.control, old).unwrap();
        stop_without_engine_lock(&engine.control, &capture, abandoned.epoch).unwrap();
        engine.finish_abandon(abandoned.epoch);
        arm_take(&mut engine, &speech_clip(400), |_, _, _, _, _| {
            String::new()
        });
        assert!(engine.begin_release_for(old).is_err());
        assert_eq!(engine.phase(), DictationPhase::Recording);
        assert!(capture.lock().unwrap().is_running());
    }

    fn unique_paths() -> Paths {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("smartvoice-core-test-{}-{}", std::process::id(), n));
        let _ = std::fs::remove_dir_all(&root);
        Paths {
            db_path: root.join("smartvoice.db"),
            settings_path: root.join("settings.json"),
            models_dir: root.join("models"),
            data_dir: root,
        }
    }

    struct RecordingSink(Arc<Mutex<String>>);

    impl Injector for RecordingSink {
        fn kind(&self) -> smartvoice_inject::InjectBackendKind {
            smartvoice_inject::InjectBackendKind::ClipboardPaste
        }
        fn probe_focus(&self) -> Result<FocusKind, smartvoice_inject::InjectError> {
            Ok(FocusKind::Editable)
        }
        fn insert_text(&self, text: &str) -> Result<(), smartvoice_inject::InjectError> {
            *self.0.lock().unwrap() = text.to_owned();
            Ok(())
        }
    }

    #[test]
    fn punctuation_switch_controls_paste_and_history() {
        let mut engine = scripted(unique_paths(), "你准备好了吗");
        let pasted = Arc::new(Mutex::new(String::new()));
        engine.injector = Box::new(RecordingSink(pasted.clone()));
        for (enabled, expected) in [(true, "你准备好了吗？"), (false, "你准备好了吗")]
        {
            let mut settings = engine.settings.clone();
            settings.auto_punctuation = enabled;
            engine.save_settings(settings).unwrap();
            assert_eq!(
                Settings::load(&engine.paths.settings_path).auto_punctuation,
                enabled
            );
            let out = engine.transcribe_chunk(chunk(), |_, _| {}).unwrap();
            assert!(out.injected);
            assert_eq!(out.record.transcript, "你准备好了吗");
            assert_eq!(&*pasted.lock().unwrap(), expected);
            assert_eq!(out.record.refined_text, expected);
            assert_eq!(
                engine
                    .kb
                    .db()
                    .get_history(&out.record.id)
                    .unwrap()
                    .unwrap()
                    .refined_text,
                expected
            );
        }
    }

    #[test]
    #[ignore = "requires the bundled punctuation model, installed ASR weights, and SMARTVOICE_TEST_MANDARIN_WAV"]
    fn punctuation_on_real_mandarin_and_cantonese_audio() {
        use smartvoice_asr::sherpa::{NEMOTRON, SENSEVOICE};
        let search = ModelSearch::from_env(None);
        let model_dir =
            smartvoice_asr::file_present(&smartvoice_asr::find_model(SENSEVOICE).unwrap(), &search)
                .unwrap()
                .0;
        let cantonese = model_dir.join("test_wavs/yue-0.wav");
        let mandarin = PathBuf::from(std::env::var_os("SMARTVOICE_TEST_MANDARIN_WAV").unwrap());
        let mut engine = Engine::open_with_secrets(
            unique_paths(),
            None,
            Arc::new(smartvoice_backend::MemorySecretStore::new()),
        )
        .unwrap();
        engine
            .load_punctuation_model(
                &Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../apps/desktop/src-tauri/resources/punctuation/model.int8.onnx"),
            )
            .unwrap();
        let pasted = Arc::new(Mutex::new(String::new()));
        engine.injector = Box::new(RecordingSink(pasted.clone()));
        for (id, lang, wav, raw) in [
            (
                SENSEVOICE,
                "zh",
                &mandarin,
                "欢迎大家来体验达摩院推出的语音识别模型",
            ),
            (SENSEVOICE, "yue", &cantonese, "两只小企鹅都有嘢食"),
            (
                NEMOTRON,
                "zh",
                &mandarin,
                "欢迎大家来体验达摩院推出的语音识别模型",
            ),
        ] {
            let mut settings = engine.settings.clone();
            settings.models_dir = Some(model_dir.parent().unwrap().display().to_string());
            settings.model_id = id.into();
            settings.asr_backend = "sherpa_onnx".into();
            settings.language = Some(lang.into());
            engine.save_settings(settings).unwrap();
            let out = engine
                .transcribe_chunk(smartvoice_audio::load_wav(wav).unwrap(), |_, _| {})
                .unwrap();
            assert!(out.injected);
            assert_eq!(out.record.transcript, raw);
            assert_eq!(out.record.refined_text, format!("{raw}。"));
            assert_eq!(*pasted.lock().unwrap(), out.record.refined_text);
            eprintln!("{id} / {lang}: {}", out.record.refined_text);
        }
    }

    #[test]
    fn scripted_pipeline_rewrites_misrecognition_and_biases_prompt() {
        let paths = unique_paths();
        let mut engine = Engine::open_with_paths(
            paths,
            Some(ScriptedBackend {
                text: "明天和通付微电开会".into(),
            }),
        )
        .unwrap();
        let mut card = smartvoice_kb::EntityCard::new("tf", "通富微电");
        card.aliases.push(smartvoice_kb::EntityAlias::new(
            "通付微电",
            "misrecognition",
            "manual",
        ));
        engine.upsert_card(card).unwrap();
        let chunk = AudioChunk {
            sample_rate_hz: 16_000,
            channels: 1,
            pcm: vec![0; 1600],
        };
        let out = engine.transcribe_chunk(chunk, |_, _| {}).unwrap();
        assert_eq!(out.record.transcript, "明天和通付微电开会");
        assert_eq!(out.record.refined_text, "明天和通富微电开会。");
        let prompt = engine
            .last_asr
            .as_ref()
            .and_then(|r| r.initial_prompt.as_deref())
            .unwrap();
        assert!(prompt.contains("以下是简体中文的句子。"));
        assert!(prompt.contains("通富微电"));
        let logs = engine.retrieval_debug(&out.record.id).unwrap();
        assert!(logs
            .iter()
            .any(|row| row.action == "rewrite" && row.tier == "high"));
        assert!(!engine.settings.llm_enabled);
    }

    #[test]
    fn history_edit_learns_on_second_pair() {
        let paths = unique_paths();
        let mut engine = Engine::open_with_paths(
            paths,
            Some(ScriptedBackend {
                text: "通付微电".into(),
            }),
        )
        .unwrap();
        engine
            .upsert_card(smartvoice_kb::EntityCard::new("tf", "通富微电"))
            .unwrap();
        let chunk = || AudioChunk {
            sample_rate_hz: 16_000,
            channels: 1,
            pcm: vec![0; 800],
        };
        let first = engine.transcribe_chunk(chunk(), |_, _| {}).unwrap();
        let ev = engine
            .update_history_text(&first.record.id, "通富微电")
            .unwrap()
            .unwrap();
        assert_eq!(ev.status, "pending");
        let second = engine.transcribe_chunk(chunk(), |_, _| {}).unwrap();
        let ev = engine
            .update_history_text(&second.record.id, "通富微电")
            .unwrap()
            .unwrap();
        assert_eq!(ev.status, "accepted");
        let cards = engine.list_cards(smartvoice_kb::CardQuery::all()).unwrap();
        assert!(cards[0]
            .aliases
            .iter()
            .any(|a| a.surface == "通付微电" && a.kind == "misrecognition"));
    }

    #[test]
    fn scripted_pipeline_writes_history() {
        let paths = unique_paths();
        let mut engine = Engine::open_with_paths(
            paths,
            Some(ScriptedBackend {
                text: "hello from test".into(),
            }),
        )
        .unwrap();
        let chunk = AudioChunk {
            sample_rate_hz: 16_000,
            channels: 1,
            pcm: vec![0; 1600],
        };
        let out = engine.transcribe_chunk(chunk, |_, _| {}).unwrap();
        assert_eq!(out.record.transcript, "hello from test");
        let hist = engine.list_history(10).unwrap();
        assert_eq!(hist.len(), 1);
    }

    #[test]
    fn settings_persist() {
        let paths = unique_paths();
        let mut engine = Engine::open_with_paths(paths, None).unwrap();
        let mut s = engine.settings.clone();
        s.hotkey = "F8".into();
        engine.save_settings(s).unwrap();
        let again = Engine::open_with_paths(
            Paths {
                data_dir: engine.paths.data_dir.clone(),
                db_path: engine.paths.db_path.clone(),
                settings_path: engine.paths.settings_path.clone(),
                models_dir: engine.paths.models_dir.clone(),
            },
            None,
        )
        .unwrap();
        assert_eq!(again.settings.hotkey, "F8");
        assert_eq!(again.settings.language.as_deref(), Some("zh"));
    }

    #[test]
    fn default_language_is_zh_with_chinese_prompt() {
        assert_eq!(Settings::default().language.as_deref(), Some("zh"));
        assert_eq!(resolve_language_hint(None).as_deref(), Some("zh"));
        assert!(resolve_initial_prompt(Some("zh")).unwrap().contains("中文"));
    }

    #[test]
    fn backend_status_selects_whisper_and_leaves_polish_off() {
        let paths = unique_paths();
        let engine =
            Engine::open_with_paths(paths, Some(ScriptedBackend { text: "hi".into() })).unwrap();
        let statuses = engine.backend_statuses(None);
        assert_eq!(statuses.len(), 2);
        let asr = statuses
            .iter()
            .find(|status| status.role == Role::Asr)
            .unwrap();
        let llm = statuses
            .iter()
            .find(|status| status.role == Role::Llm)
            .unwrap();
        assert_eq!(asr.kind, BackendKind::WhisperInproc);
        assert_eq!(asr.model.as_deref(), Some("whisper-base"));
        assert_eq!(llm.kind, BackendKind::Ollama);
        assert_eq!(llm.model.as_deref(), Some("qwen3:1.7b-q4_K_M"));
        assert_eq!(llm.state, smartvoice_backend::BackendState::Unconfigured);
        assert!(llm.error.is_none());
        assert!(!engine.settings.llm_enabled);
    }

    #[test]
    fn model_status_download_target_is_engine_models_dir() {
        let paths = unique_paths();
        let mut engine = Engine::open_with_paths(paths, None).unwrap();
        // Isolate from a real ~/.cache/smartvoice/models leftover on the machine.
        engine.settings.models_dir = None;
        let search = engine.model_search();
        assert!(search.env_dir.is_none());
        assert_eq!(search.platform_dir, engine.paths.models_dir);
        let extra = engine.paths.data_dir.join("configured-models");
        let mut s = engine.settings.clone();
        s.models_dir = Some(extra.to_string_lossy().into_owned());
        engine.save_settings(s).unwrap();
        assert_eq!(
            engine.model_search().settings_dir.as_deref(),
            Some(extra.as_path())
        );
        let st = engine.model_status().unwrap();
        if !st.present {
            assert_eq!(
                st.path,
                engine
                    .paths
                    .models_dir
                    .join("whisper-base")
                    .join("ggml-base.bin")
            );
            assert_eq!(st.source, smartvoice_asr::ModelSource::Missing);
        }
    }

    #[test]
    fn every_catalog_release_has_indexed_details() {
        let engine = Engine::open_with_paths(unique_paths(), None).unwrap();
        for model in engine.model_catalog().into_iter().filter(|row| !row.custom) {
            let info = model
                .info
                .expect("catalog release missing from models/index.csv");
            assert_eq!(info.model_id, model.id);
            assert!(info.size_mb > 0.0 && !info.size_basis.is_empty());
            assert!(!info.upstream_languages.is_empty() && !info.model_url.is_empty());
            if model.service == "asr" {
                assert!(!info.quality_evidence.is_empty() && !info.quality_source.is_empty());
            }
            if model.engine == "sglang-omni" {
                assert_eq!(model.acquisition, "publisher");
                assert!(info.display_name.contains("4-bit"));
            }
        }
    }

    #[test]
    fn catalog_lists_large_file_without_hashing() {
        let paths = unique_paths();
        std::fs::create_dir_all(&paths.models_dir).unwrap();
        let file = paths.models_dir.join("whisper-base").join("ggml-base.bin");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, vec![1u8; 32 * 1024 * 1024]).unwrap();
        let engine = Engine::open_with_paths(paths, None).unwrap();
        let started = std::time::Instant::now();
        let catalog = engine.model_catalog();
        let ms = started.elapsed().as_millis();
        eprintln!("MEASURE model_catalog_32mib_ms={ms}");
        let row = catalog
            .iter()
            .find(|row| row.id == "whisper-base")
            .expect("whisper-base");
        assert!(row.present);
        assert!(!row.verified);
        assert!(ms < 200, "catalog took {ms}ms");
    }

    #[test]
    fn endpoint_secret_never_lands_in_settings_json() {
        let paths = unique_paths();
        let settings_path = paths.settings_path.clone();
        let secrets = Arc::new(smartvoice_backend::MemorySecretStore::new());
        let mut engine = Engine::open_with_secrets(paths, None, secrets.clone()).unwrap();
        let view = engine
            .upsert_endpoint(smartvoice_storage::StoredEndpoint {
                id: "e1".into(),
                service: "asr".into(),
                kind: "lan".into(),
                name: "3090".into(),
                base_url: "http://192.168.1.42:8000/v1".into(),
                auth: "lan_token".into(),
                remote_model: "Qwen3-ASR-1.7B".into(),
                primary: true,
            })
            .unwrap();
        assert!(view.secret_hint.is_none());
        assert_eq!(engine.settings.asr_backend, "whisper_inproc");
        let saved = engine
            .set_endpoint_secret("e1", "sk-live-secret-abcd")
            .unwrap();
        assert_eq!(saved.secret_hint.as_deref(), Some("sk-…abcd"));
        assert!(saved.secret_set);
        assert_eq!(engine.settings.asr_backend, "lan_server");
        let json = std::fs::read_to_string(&settings_path).unwrap();
        assert!(!json.contains("sk-live-secret-abcd"));
        assert!(!json.contains("sk-…abcd"));
        assert_eq!(
            secrets.get("endpoint:e1").unwrap().as_deref(),
            Some("sk-live-secret-abcd")
        );
        let catalog = engine.model_catalog();
        assert!(catalog
            .iter()
            .any(|row| row.id == "whisper-base" && row.service == "asr"));
        assert!(catalog
            .iter()
            .any(|row| row.service == "tts" && row.planned));
        let info = engine.host_info();
        assert!(!info.chip.is_empty());
        let missing = engine.start_model("qwen3-asr-0.6b-q4").unwrap_err();
        assert!(missing.to_string().contains("没找到模型目录"), "{missing}");
        assert!(missing.to_string().contains("不会移动"));
    }

    #[test]
    fn incomplete_omni_model_keeps_scripted_dictation_on_whisper() {
        let paths = unique_paths();
        std::fs::create_dir_all(&paths.models_dir).unwrap();
        let folder = paths.models_dir.join("Qwen3-ASR-0.6B-4bit");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("config.json"), b"{}\n").unwrap();
        let loose = paths.models_dir.join("loose.bin");
        std::fs::write(&loose, b"stay").unwrap();
        let mut engine = scripted(paths, "仍走 whisper");
        let mut settings = engine.settings_view();
        settings.models_dir = Some(engine.paths.models_dir.display().to_string());
        settings.asr_warmup = false;
        engine.save_settings(settings).unwrap();
        let err = engine.start_model("qwen3-asr-0.6b-q4").unwrap_err();
        assert!(err.to_string().contains("没找到模型目录"), "{err}");
        assert_eq!(std::fs::read(&loose).unwrap(), b"stay");
        assert!(folder.join("config.json").is_file());
        let chunk = AudioChunk {
            sample_rate_hz: 16_000,
            channels: 1,
            pcm: vec![0; 1600],
        };
        let out = engine.transcribe_chunk(chunk, |_, _| {}).unwrap();
        assert_eq!(out.record.transcript, "仍走 whisper");
        assert!(!engine.backends.omni_native_ready());
    }

    #[test]
    fn omni_toggle_during_a_live_session_applies_on_flush() {
        let mut engine = scripted(unique_paths(), "仍走 whisper");
        let root = engine.paths.data_dir.join("omni-bin");
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("qwen3_asr_server");
        std::fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&script).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&script, perms).unwrap();
        }
        engine
            .backends
            .start_omni(smartvoice_backend::OmniStart {
                model_id: "qwen3-asr-0.6b-q4".into(),
                model_dir: root,
                model_name: "Qwen3-ASR-0.6B-4bit".into(),
                binary: Some(script),
                warmup: false,
            })
            .unwrap();
        assert_ne!(engine.backends.omni_snapshot().phase, OmniPhase::Stopped);
        let search = engine.model_search();
        assert!(search.env_dir.is_none());
        assert_eq!(search.xdg_dir, engine.paths.models_dir);
        assert_eq!(search.platform_dir, engine.paths.models_dir);
        engine.settings.local_omni_enabled = true;
        engine.arm_session();
        let mut off = engine.settings.clone();
        off.local_omni_enabled = false;
        engine.save_settings(off).unwrap();
        assert_ne!(
            engine.backends.omni_snapshot().phase,
            OmniPhase::Stopped,
            "disable during a press must not stop the child yet"
        );
        engine.finish_session();
        assert_eq!(engine.backends.omni_snapshot().phase, OmniPhase::Stopped);
        assert!(!engine.omni_deferred);

        engine.arm_session();
        let mut on = engine.settings.clone();
        on.local_omni_enabled = true;
        on.local_omni_model = "qwen3-asr-0.6b-q4".into();
        on.asr_backend = "mlx_sidecar".into();
        engine.save_settings(on).unwrap();
        assert_eq!(engine.backends.omni_snapshot().phase, OmniPhase::Stopped);
        engine.finish_session();
        let snap = engine.backends.omni_snapshot();
        assert_eq!(snap.phase, OmniPhase::Failed);
        assert!(
            snap.message_zh.contains("没找到模型目录") || snap.message_zh.contains("不会移动"),
            "{}",
            snap.message_zh
        );
        assert!(!engine.omni_deferred);
    }

    #[test]
    fn idle_save_applies_a_deferred_omni_stop() {
        let mut engine = scripted(unique_paths(), "仍走 whisper");
        let root = engine.paths.data_dir.join("omni-bin");
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("qwen3_asr_server");
        std::fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&script).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&script, perms).unwrap();
        }
        engine
            .backends
            .start_omni(smartvoice_backend::OmniStart {
                model_id: "qwen3-asr-0.6b-q4".into(),
                model_dir: root,
                model_name: "Qwen3-ASR-0.6B-4bit".into(),
                binary: Some(script),
                warmup: false,
            })
            .unwrap();
        engine.settings.local_omni_enabled = false;
        engine.omni_deferred = true;
        assert_ne!(engine.backends.omni_snapshot().phase, OmniPhase::Stopped);
        let mut saved = engine.settings.clone();
        saved.hotkey = "F8".into();
        engine.save_settings(saved).unwrap();
        assert_eq!(engine.backends.omni_snapshot().phase, OmniPhase::Stopped);
        assert!(!engine.omni_deferred);
    }

    #[test]
    fn unreachable_lan_waits_for_confirm_and_does_not_paste() {
        let paths = unique_paths();
        std::fs::create_dir_all(&paths.models_dir).unwrap();
        let ggml = paths.models_dir.join("whisper-base").join("ggml-base.bin");
        std::fs::create_dir_all(ggml.parent().unwrap()).unwrap();
        std::fs::write(&ggml, b"dummy-ggml").unwrap();
        let secrets = Arc::new(smartvoice_backend::MemorySecretStore::default());
        secrets
            .set(smartvoice_backend::ASR_KEY_ACCOUNT, "lan-token")
            .unwrap();
        let mut engine = Engine::open_with_secrets(paths, None, secrets).unwrap();
        let mut settings = engine.settings_view();
        settings.asr_backend = "lan_server".into();
        settings.asr_endpoint = "http://127.0.0.1:1/v1".into();
        settings.asr_remote_model = "whisper-1".into();
        settings.fallback_policy = "ask".into();
        settings.fallback_model = "whisper-base".into();
        settings.models_dir = Some(engine.paths.models_dir.display().to_string());
        engine.save_settings(settings).unwrap();
        let chunk = AudioChunk {
            sample_rate_hz: 16_000,
            channels: 1,
            pcm: vec![0; 1600],
        };
        let out = engine.transcribe_chunk(chunk, |_, _| {}).unwrap();
        assert!(!out.injected);
        let notice = out.notice.expect("notice");
        assert!(
            notice.contains("127.0.0.1:1"),
            "notice should name the endpoint: {notice}"
        );
        let status = engine.backend_statuses(Some(Role::Asr));
        assert_eq!(status[0].state, BackendState::AwaitingFallbackConfirm);
        assert!(engine.settings_view().asr_api_key.is_none());
    }

    fn write_ggml(paths: &Paths) {
        let ggml = paths.models_dir.join("whisper-base").join("ggml-base.bin");
        std::fs::create_dir_all(ggml.parent().unwrap()).unwrap();
        std::fs::write(&ggml, b"dummy-ggml").unwrap();
    }

    fn scripted(paths: Paths, text: &str) -> Engine {
        std::fs::create_dir_all(&paths.data_dir).unwrap();
        Settings {
            asr_warmup: false,
            ..Settings::default()
        }
        .save(&paths.settings_path)
        .unwrap();
        Engine::open_with_paths(paths, Some(ScriptedBackend { text: text.into() })).unwrap()
    }

    fn chunk() -> AudioChunk {
        AudioChunk {
            sample_rate_hz: 16_000,
            channels: 1,
            pcm: vec![0; 1600],
        }
    }

    #[test]
    fn streaming_off_matches_the_batch_path() {
        let mut off = scripted(unique_paths(), "你好");
        off.settings.streaming_asr = false;
        off.arm_session();
        assert_eq!(off.session.as_ref().unwrap().mode(), StreamMode::Batch);
        assert!(off.session_notice.is_none());
        let turned_off = off.transcribe_chunk(chunk(), |_, _| {}).unwrap();
        off.finish_session();

        let mut plain = scripted(unique_paths(), "你好");
        plain.settings.streaming_asr = false;
        let batch = plain.transcribe_chunk(chunk(), |_, _| {}).unwrap();

        assert_eq!(turned_off.record.transcript, batch.record.transcript);
        assert_eq!(turned_off.record.refined_text, batch.record.refined_text);
        assert_eq!(turned_off.notice, batch.notice);
        assert!(turned_off.notice.is_none());
        assert_eq!(turned_off.injected, batch.injected);
    }

    #[test]
    fn streaming_batch_fallback_notifies_and_still_returns_text() {
        let mut engine = scripted(unique_paths(), "松开后的句子");
        engine.settings.model_id = "missing-model-for-batch-test".into();
        engine.settings.streaming_asr = true;
        engine.arm_session();
        assert_eq!(engine.session.as_ref().unwrap().mode(), StreamMode::Batch);
        let out = engine.transcribe_chunk(chunk(), |_, _| {}).unwrap();
        assert_eq!(out.record.transcript, "松开后的句子");
        assert_eq!(out.notice.as_deref(), Some(BATCH_FALLBACK_NOTICE));
        engine.finish_session();
    }

    #[test]
    fn local_whisper_file_negotiates_rolling_without_a_notice() {
        let paths = unique_paths();
        write_ggml(&paths);
        let mut engine = scripted(paths, "边说边出");
        engine.settings.streaming_asr = true;
        engine.settings.models_dir = Some(engine.paths.models_dir.display().to_string());
        engine.arm_session();
        assert_eq!(engine.session.as_ref().unwrap().mode(), StreamMode::Rolling);
        let out = engine.transcribe_chunk(chunk(), |_, _| {}).unwrap();
        assert_eq!(out.record.transcript, "边说边出");
        assert!(out.notice.is_none());
        engine.finish_session();
    }

    #[test]
    fn unreachable_url_warning_wins_over_the_stream_notice() {
        let paths = unique_paths();
        write_ggml(&paths);
        let secrets = Arc::new(smartvoice_backend::MemorySecretStore::default());
        secrets
            .set(smartvoice_backend::ASR_KEY_ACCOUNT, "lan-token")
            .unwrap();
        let mut engine = Engine::open_with_secrets(paths, None, secrets).unwrap();
        let mut settings = engine.settings_view();
        settings.streaming_asr = true;
        settings.asr_backend = "lan_server".into();
        settings.asr_endpoint = "http://127.0.0.1:1/v1".into();
        settings.asr_remote_model = "whisper-1".into();
        settings.fallback_policy = "ask".into();
        settings.fallback_model = "whisper-base".into();
        settings.models_dir = Some(engine.paths.models_dir.display().to_string());
        engine.save_settings(settings).unwrap();
        engine.arm_session();
        assert_eq!(engine.backends.asr_kind(), BackendKind::LanServer);
        assert_eq!(engine.session.as_ref().unwrap().mode(), StreamMode::Batch);
        let out = engine.transcribe_chunk(chunk(), |_, _| {}).unwrap();
        assert!(!out.injected);
        let notice = out.notice.expect("notice");
        assert!(
            notice.contains("127.0.0.1:1"),
            "unreachable warning should name the endpoint: {notice}"
        );
        assert!(
            !notice.contains("边说边出字"),
            "url warning should stay in front of the stream notice: {notice}"
        );
        assert_eq!(engine.backends.asr_kind(), BackendKind::LanServer);
        let status = engine.backend_statuses(Some(Role::Asr));
        assert_eq!(status[0].state, BackendState::AwaitingFallbackConfirm);
        engine.finish_session();
        assert_eq!(engine.backends.asr_kind(), BackendKind::LanServer);
    }

    #[test]
    fn mid_session_model_change_waits_until_the_press_ends() {
        let paths = unique_paths();
        write_ggml(&paths);
        let mut engine = scripted(paths, "冻结这段");
        engine.settings.models_dir = Some(engine.paths.models_dir.display().to_string());
        engine.settings.streaming_asr = true;
        engine.arm_session();
        assert_eq!(engine.backends.asr_model(), "whisper-base");
        let mut next = engine.settings.clone();
        next.model_id = "whisper-small".into();
        next.polish_mode = "off".into();
        next.llm_enabled = true;
        engine.save_settings(next).unwrap();
        assert_eq!(engine.settings.model_id, "whisper-small");
        assert_eq!(engine.backends.asr_model(), "whisper-base");
        assert_eq!(engine.backends.asr_kind(), BackendKind::WhisperInproc);
        engine
            .backend_switch(
                Role::Asr,
                BackendKind::WhisperInproc,
                "whisper-tiny".into(),
                None,
            )
            .unwrap();
        assert_eq!(engine.settings.model_id, "whisper-tiny");
        assert_eq!(engine.backends.asr_model(), "whisper-base");
        let out = engine.transcribe_chunk(chunk(), |_, _| {}).unwrap();
        assert_eq!(out.record.model.as_deref(), Some("whisper-base"));
        assert_eq!(out.record.transcript, "冻结这段");
        assert!(out.notice.is_none());
        engine.finish_session();
        assert_eq!(engine.backends.asr_model(), "whisper-base");
        engine.flush_deferred_profile();
        assert_eq!(engine.backends.asr_model(), "whisper-tiny");
        assert!(!engine.session_live());
    }

    #[test]
    fn polish_off_is_frozen_even_if_llm_is_enabled() {
        let mut engine = scripted(unique_paths(), "不用润色");
        engine.settings.llm_enabled = true;
        engine.settings.polish_mode = "off".into();
        engine.arm_session();
        assert!(!engine.session_polish);
        engine.settings.polish_mode = "end_only".into();
        assert!(!engine.polish_this_turn());
        engine.finish_session();
    }

    struct ReleaseFlag(Arc<AtomicBool>);

    impl Drop for ReleaseFlag {
        fn drop(&mut self) {
            self.0.store(false, Ordering::SeqCst);
        }
    }

    /// Quiet room, then a tone. The first 200 ms is the ambient floor, so the
    /// tone has to rise above it before the gate calls it speech.
    fn speech_clip(ms: usize) -> Vec<i16> {
        let mut pcm = noise(3_200, 0.002, 3);
        pcm.extend(tone(ms, 0.35, 220.0));
        pcm
    }

    fn tone(ms: usize, amp: f32, hz: f32) -> Vec<i16> {
        let n = ms.saturating_mul(16);
        (0..n)
            .map(|i| {
                let sample = (i as f32 * hz * std::f32::consts::TAU / 16_000.0).sin() * amp;
                (sample * 32_767.0).clamp(-32_768.0, 32_767.0) as i16
            })
            .collect()
    }

    fn noise(n: usize, amp: f32, seed: u32) -> Vec<i16> {
        let mut x = seed | 1;
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let unit = (x >> 8) as f32 / (1u32 << 24) as f32;
                let sample = (unit * 2.0 - 1.0) * amp;
                (sample * 32_767.0).clamp(-32_768.0, 32_767.0) as i16
            })
            .collect()
    }

    fn cough_clip() -> Vec<i16> {
        let mut pcm = noise(8_000, 0.002, 1);
        pcm.extend(noise(1_920, 0.85, 9));
        pcm.extend(vec![0; 8_000]);
        pcm.extend(noise(1_920, 0.85, 11));
        pcm.extend(vec![0; 16_000 * 2]);
        pcm
    }

    fn arm_take(
        engine: &mut Engine,
        pcm: &[i16],
        decode: impl FnMut(&[i16], u64, u64, &str, &AtomicBool) -> String + Send + 'static,
    ) {
        engine.settings.asr_warmup = false;
        engine.set_phase(DictationPhase::Recording);
        engine.set_session_live(true);
        engine.capture_mut().set_running_for_test(true);
        engine.capture_mut().inject_16k_for_test(pcm);
        let stream = smartvoice_backend::RollingStream::with_decoder(
            smartvoice_backend::StreamConfig::default(),
            "script",
            decode,
        );
        let view = engine.capture_mut().view();
        engine.rolling = Some(rolling::spawn_rolling(rolling::RollingLaunch {
            view,
            stream: Box::new(stream),
            prompt: String::new(),
            confirm: 2,
            lookback_ms: 8_000,
            revision_enabled: true,
            session_id: "release-test".into(),
        }));
    }

    fn wait_until(mut pred: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if pred() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn cough_only_release_discards_without_waiting_for_a_stuck_draft() {
        let stuck = Arc::new(AtomicBool::new(true));
        let _clear = ReleaseFlag(Arc::clone(&stuck));
        let flag = Arc::clone(&stuck);
        let mut engine = scripted(unique_paths(), "SHOULD_NOT_PASTE");
        arm_take(
            &mut engine,
            &cough_clip(),
            move |_pcm, _s, _e, _p, cancel| {
                let started = Instant::now();
                while flag.load(Ordering::SeqCst) && started.elapsed() < Duration::from_secs(30) {
                    if cancel.load(Ordering::SeqCst) {
                        return String::new();
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                String::new()
            },
        );
        let started = Instant::now();
        let out = engine.finish_dictation(|_, _| {}).unwrap();
        let ms = started.elapsed();
        eprintln!("smartvoice: test cough release_ms={}", ms.as_millis());
        assert!(
            ms < Duration::from_millis(300),
            "cough release took {}ms",
            ms.as_millis()
        );
        assert_eq!(out.notice.as_deref(), Some(NO_SPEECH_NOTICE));
        assert!(out.record.transcript.is_empty());
        assert!(engine.list_history(10).unwrap().is_empty());
    }

    #[test]
    fn release_while_draft_is_stuck_finishes_without_slot_wait() {
        let stuck = Arc::new(AtomicBool::new(true));
        let _clear = ReleaseFlag(Arc::clone(&stuck));
        let started_decode = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stuck);
        let entered = Arc::clone(&started_decode);
        let mut engine = scripted(unique_paths(), "你好");
        arm_take(
            &mut engine,
            &speech_clip(1_600),
            move |_pcm, _s, _e, _p, _cancel| {
                entered.store(true, Ordering::SeqCst);
                let started = Instant::now();
                while flag.load(Ordering::SeqCst) && started.elapsed() < Duration::from_secs(30) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                String::from("你好")
            },
        );
        assert!(
            wait_until(|| started_decode.load(Ordering::SeqCst)),
            "draft never entered the stuck decoder"
        );
        let started = Instant::now();
        let out = engine.finish_dictation(|_, _| {}).unwrap();
        let ms = started.elapsed();
        eprintln!(
            "smartvoice: trace t={} case=speech-stuck-draft step=outcome notice={} transcript={} release_ms={}",
            unix_ms(),
            out.notice.as_deref().unwrap_or(""),
            out.record.transcript,
            ms.as_millis()
        );
        assert!(
            ms < Duration::from_millis(400),
            "stuck draft release took {}ms",
            ms.as_millis()
        );
        assert_ne!(out.notice.as_deref(), Some(RECOGNITION_TIMEOUT_NOTICE));
        assert_eq!(out.record.transcript, "你好");
        assert!(!engine.list_history(10).unwrap().is_empty());
    }

    #[test]
    fn hallucination_draft_is_discarded_as_no_speech() {
        let mut engine = scripted(unique_paths(), "SHOULD_NOT_PASTE");
        arm_take(
            &mut engine,
            &speech_clip(1_600),
            |_pcm, _s, _e, _p, _cancel| "谢谢观看".into(),
        );
        assert!(
            wait_until(|| {
                engine
                    .rolling
                    .as_ref()
                    .is_some_and(|handle| handle.report().stream_text.contains("谢谢观看"))
            }),
            "draft text never became the hallucination"
        );
        let started = Instant::now();
        let out = engine.finish_dictation(|_, _| {}).unwrap();
        let ms = started.elapsed();
        eprintln!(
            "smartvoice: test hallucination release_ms={}",
            ms.as_millis()
        );
        assert!(
            ms < Duration::from_millis(300),
            "hallucination release took {}ms",
            ms.as_millis()
        );
        assert_eq!(out.notice.as_deref(), Some(NO_SPEECH_NOTICE));
        assert!(engine.list_history(10).unwrap().is_empty());
    }

    #[test]
    fn settings_snapshot_is_readable_while_the_engine_mutex_is_held() {
        let engine = Arc::new(std::sync::Mutex::new(scripted(unique_paths(), "hi")));
        let handle = engine.lock().unwrap().settings_handle();
        let held = Arc::clone(&engine);
        let (locked_tx, locked_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let guard = held.lock().unwrap();
            locked_tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(400));
            drop(guard);
        });
        locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let started = Instant::now();
        let _settings = handle.read().unwrap_or_else(|err| err.into_inner()).clone();
        let ms = started.elapsed();
        eprintln!("smartvoice: test settings snap wait_ms={}", ms.as_millis());
        assert!(
            ms < Duration::from_millis(50),
            "settings snapshot waited {}ms",
            ms.as_millis()
        );
        worker.join().unwrap();
    }

    #[test]
    fn dictionary_read_returns_while_a_stuck_draft_is_joined() {
        let stuck = Arc::new(AtomicBool::new(true));
        let _clear = ReleaseFlag(Arc::clone(&stuck));
        let started_decode = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stuck);
        let entered = Arc::clone(&started_decode);
        let engine = Arc::new(std::sync::Mutex::new(scripted(
            unique_paths(),
            "SHOULD_NOT_PASTE",
        )));
        {
            let mut guard = engine.lock().unwrap();
            arm_take(
                &mut guard,
                &speech_clip(1_600),
                move |_pcm, _s, _e, _p, _cancel| {
                    entered.store(true, Ordering::SeqCst);
                    let started = Instant::now();
                    while flag.load(Ordering::SeqCst) && started.elapsed() < Duration::from_secs(30)
                    {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    String::new()
                },
            );
        }
        assert!(
            wait_until(|| started_decode.load(Ordering::SeqCst)),
            "draft never entered the stuck decoder"
        );
        let (ready_tx, ready_rx) = mpsc::channel();
        let worker_engine = Arc::clone(&engine);
        let worker = std::thread::spawn(move || {
            let mut guard = worker_engine.lock().unwrap();
            let step = guard.begin_release().unwrap();
            drop(guard);
            ready_tx.send(()).unwrap();
            match step {
                ReleaseStep::Pending(mut pending) => pending.join_draft(),
                ReleaseStep::Done(out) => {
                    panic!("expected a speech take, notice={:?}", out.notice)
                }
            }
        });
        ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let started = Instant::now();
        let cards = engine
            .lock()
            .unwrap()
            .list_cards(smartvoice_kb::CardQuery::all())
            .unwrap();
        let ms = started.elapsed();
        eprintln!(
            "smartvoice: test list_cards during draft join wait_ms={}",
            ms.as_millis()
        );
        assert!(cards.is_empty());
        assert!(
            ms < Duration::from_millis(200),
            "list_cards waited {}ms while a draft was joining",
            ms.as_millis()
        );
        worker.join().unwrap();
    }

    fn unix_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }

    /// 60 Hz hum plus a slow drift, about -40..-30 dBFS. This is the Mac mic
    /// floor that the fixed -55 dB gate treats as voiced speech.
    fn room_hum(ms: usize) -> Vec<i16> {
        let n = ms.saturating_mul(16);
        let mut drift = 0.0f32;
        let mut x = 11u32 | 1;
        (0..n)
            .map(|i| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let unit = (x >> 8) as f32 / (1u32 << 24) as f32;
                drift = drift * 0.985 + (unit * 2.0 - 1.0) * 0.004;
                let t = i as f32 / 16_000.0;
                let hum = (t * 60.0 * std::f32::consts::TAU).sin() * 0.015
                    + (t * 120.0 * std::f32::consts::TAU).sin() * 0.008;
                ((hum + drift) * 32_767.0).clamp(-32_768.0, 32_767.0) as i16
            })
            .collect()
    }

    fn trace_case(label: &str, pcm: &[i16]) -> (DictationOutcome, u128) {
        let mut engine = scripted(unique_paths(), "SHOULD_NOT_PASTE");
        arm_take(&mut engine, pcm, |_pcm, _s, _e, _p, _cancel| String::new());
        let snap = engine.capture_mut().speech_snapshot();
        eprintln!(
            "smartvoice: trace t={} case={label} step=snapshot press_ms={} saw_speech={} voiced_ms={} noise_floor={}",
            unix_ms(),
            snap.duration_ms,
            snap.saw_speech,
            snap.voiced_ms,
            snap.noise_floor_db
        );
        let started = Instant::now();
        let out = engine.finish_dictation(|_, _| {}).unwrap();
        let release_ms = started.elapsed().as_millis();
        eprintln!(
            "smartvoice: trace t={} case={label} step=outcome notice={} transcript_empty={} release_ms={release_ms}",
            unix_ms(),
            out.notice.as_deref().unwrap_or(""),
            out.record.transcript.is_empty(),
        );
        assert!(engine.list_history(10).unwrap().is_empty());
        (out, release_ms)
    }

    #[test]
    fn trace_one_second_silence_and_room_noise() {
        let (silence, silence_ms) = trace_case("silence-1s", &vec![0i16; 16_000]);
        assert_eq!(silence.notice.as_deref(), Some(NO_SPEECH_NOTICE));
        assert!(silence.record.transcript.is_empty());
        assert!(silence_ms < 300, "silence release took {silence_ms}ms");

        let (room, room_ms) = trace_case("room-1s", &room_hum(1_000));
        assert_eq!(room.notice.as_deref(), Some(NO_SPEECH_NOTICE));
        assert!(room.record.transcript.is_empty());
        assert!(room_ms < 300, "room release took {room_ms}ms");
    }

    #[test]
    fn click_then_room_hum_is_no_speech() {
        let mut pcm = vec![0i16; 80 * 16];
        pcm.extend(tone(40, 0.9, 180.0));
        pcm.extend(room_hum(1_400));
        let mut engine = scripted(unique_paths(), "SHOULD_NOT_PASTE");
        arm_take(&mut engine, &pcm, |_pcm, _s, _e, _p, _cancel| {
            "(字幕:J Chong)".into()
        });
        let snap = engine.capture_mut().speech_snapshot();
        eprintln!(
            "smartvoice: trace t={} case=click-hum step=snapshot press_ms={} saw_speech={} voiced_ms={} noise_floor={}",
            unix_ms(),
            snap.duration_ms,
            snap.saw_speech,
            snap.voiced_ms,
            snap.noise_floor_db
        );
        assert!(
            !snap.saw_speech,
            "click then hum looked like speech, voiced_ms={} floor={}",
            snap.voiced_ms, snap.noise_floor_db
        );
        assert!(snap.voiced_ms < 280, "voiced_ms={}", snap.voiced_ms);
        assert!(
            snap.noise_floor_db > -80 && snap.noise_floor_db < -15,
            "floor should be the hum, not -100: {}",
            snap.noise_floor_db
        );
        let started = Instant::now();
        let out = engine.finish_dictation(|_, _| {}).unwrap();
        let ms = started.elapsed().as_millis();
        assert_eq!(out.notice.as_deref(), Some(NO_SPEECH_NOTICE));
        assert!(out.record.transcript.is_empty());
        assert!(!out.injected);
        assert!(engine.list_history(10).unwrap().is_empty());
        assert!(ms < 300, "click-hum release took {ms}ms");
    }

    #[test]
    fn final_parenthesized_credit_is_not_pasted() {
        let mut engine = scripted(unique_paths(), "(字幕:J Chong)");
        arm_take(
            &mut engine,
            &speech_clip(1_600),
            |_pcm, _s, _e, _p, _cancel| "你好".into(),
        );
        let out = engine.finish_dictation(|_, _| {}).unwrap();
        assert_eq!(out.notice.as_deref(), Some(NO_SPEECH_NOTICE));
        assert!(out.record.transcript.is_empty());
        assert!(!out.injected);
        assert!(engine.list_history(10).unwrap().is_empty());
    }

    #[test]
    fn stuck_final_abandon_lets_the_next_take_finish() {
        let mut engine = scripted(unique_paths(), "下一句");
        engine.settings.asr_warmup = false;
        let (block_tx, block_rx) = mpsc::channel::<()>();
        let entered = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&entered);
        let worker = std::thread::spawn(move || {
            flag.store(true, Ordering::SeqCst);
            let _ = block_rx.recv();
        });
        assert!(
            wait_until(|| entered.load(Ordering::SeqCst)),
            "the stuck final never started"
        );

        engine.set_phase(DictationPhase::Transcribing);
        engine.set_session_live(true);
        let epoch = engine.begin_final();
        engine.abandon_stuck_final();
        assert_eq!(engine.phase(), DictationPhase::Idle);
        assert!(!engine.session_live());
        assert_ne!(engine.final_epoch(), epoch);
        assert!(
            !worker.is_finished(),
            "the stuck final returned before the next session started"
        );

        let begin = engine.begin_dictation();
        assert!(
            !matches!(begin, Err(CoreError::AlreadyRecording)),
            "the next press is still blocked: {begin:?}"
        );

        // begin_dictation selects the configured Silero detector. Feed it speech
        // so this exercises the next final pass after the abandoned session.
        arm_take(
            &mut engine,
            &speech_fixture().pcm,
            |_pcm, _s, _e, _p, _cancel| String::new(),
        );
        assert_eq!(engine.phase(), DictationPhase::Recording);
        let (job, run) = late_paste(&engine, "卡住了");
        let stale = engine.finish_job_epoch(epoch, job, run).unwrap();
        assert_eq!(stale.notice.as_deref(), Some(RECOGNITION_TIMEOUT_NOTICE));
        assert!(stale.record.transcript.is_empty());
        assert_eq!(
            engine.phase(),
            DictationPhase::Recording,
            "a late final reset the take that replaced it"
        );
        assert!(engine
            .list_history(10)
            .unwrap()
            .iter()
            .all(|row| row.transcript != "卡住了"));

        let out = engine.finish_dictation(|_, _| {}).unwrap();
        assert_eq!(out.record.transcript, "下一句");
        assert_ne!(out.notice.as_deref(), Some(RECOGNITION_TIMEOUT_NOTICE));
        assert_eq!(engine.phase(), DictationPhase::Idle);
        assert!(engine
            .list_history(10)
            .unwrap()
            .iter()
            .any(|row| row.transcript == "下一句"));

        drop(block_tx);
        worker.join().expect("stuck final");
    }

    #[test]
    fn hotkey_pump_rejects_begin_while_recovery_is_incomplete() {
        use smartvoice_hotkey::{
            spawn_dictation_pump, DictationActivity, HotkeyAction, HotkeyEvent, KeyEventKind,
        };
        use std::sync::atomic::AtomicUsize;

        let engine = Arc::new(EngineLock::new(scripted(unique_paths(), "下一句")));
        let (control, capture, settings) = {
            let mut guard = engine.lock_traced("test-setup");
            guard.settings.asr_warmup = false;
            (
                guard.session_control(),
                guard.capture_handle(),
                guard.settings.clone(),
            )
        };
        let begins = Arc::new(AtomicUsize::new(0));
        let results = Arc::new(Mutex::new(Vec::<String>::new()));
        let finish_entered = Arc::new(AtomicBool::new(false));
        let finish_done = Arc::new(AtomicBool::new(false));
        let (unblock_tx, block_rx) = mpsc::channel::<()>();
        let block_rx = Arc::new(Mutex::new(Some(block_rx)));
        let (tx, rx) = mpsc::channel();

        let control_act = Arc::clone(&control);
        let engine_begin = Arc::clone(&engine);
        let _ = (capture, settings);
        let begins_begin = Arc::clone(&begins);
        let results_begin = Arc::clone(&results);
        let engine_finish = Arc::clone(&engine);
        let entered = Arc::clone(&finish_entered);
        let done = Arc::clone(&finish_done);
        let blocker = Arc::clone(&block_rx);
        let pump = spawn_dictation_pump(
            rx,
            move || {
                // The pump must not take the engine mutex. Phase lives on the
                // session gate, which the stuck final does not hold.
                let activity = match control_act.phase() {
                    DictationPhase::Idle => DictationActivity::Idle,
                    DictationPhase::Recording => DictationActivity::Recording,
                    _ => DictationActivity::Busy,
                };
                (true, activity)
            },
            move || {
                let n = begins_begin.fetch_add(1, Ordering::SeqCst);
                if let Some(mut guard) =
                    engine_begin.try_lock_for("begin", Duration::from_millis(200))
                {
                    let label = match guard.begin_dictation() {
                        Ok(()) => "ok".to_string(),
                        Err(err) => err.to_string(),
                    };
                    results_begin
                        .lock()
                        .unwrap_or_else(|err| err.into_inner())
                        .push(label);
                    // CI has no microphone, so a press that reached the engine does not
                    // open a device. Mark the hold anyway; the release is what starts
                    // the final that must not block the next press.
                    if n == 0 && !matches!(guard.phase(), DictationPhase::Recording) {
                        guard.set_phase(DictationPhase::Recording);
                        guard.set_session_live(true);
                    }
                    return;
                }
                results_begin
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .push(RECOVERY_NOTICE.into());
            },
            move || {
                // Hold the engine mutex for the whole stuck final. That is the
                // Mac failure: `finish-execute-enter` has run, and try_lock
                // still fails until this guard drops.
                let mut guard = engine_finish.lock_traced("final-compute");
                guard.set_phase(DictationPhase::Transcribing);
                guard.set_session_live(true);
                let _epoch = guard.begin_final();
                entered.store(true, Ordering::SeqCst);
                if let Some(rx) = blocker.lock().unwrap_or_else(|err| err.into_inner()).take() {
                    let _ = rx.recv();
                }
                drop(guard);
                done.store(true, Ordering::SeqCst);
            },
        );

        let press = HotkeyEvent {
            action: HotkeyAction::Dictation,
            kind: KeyEventKind::Press,
        };
        let release = HotkeyEvent {
            action: HotkeyAction::Dictation,
            kind: KeyEventKind::Release,
        };
        tx.send(press.clone()).expect("press");
        assert!(
            wait_until(|| begins.load(Ordering::SeqCst) >= 1),
            "the first press never reached begin_dictation"
        );
        assert!(
            wait_until(|| control.phase() == DictationPhase::Recording),
            "the hold never became Recording"
        );
        tx.send(release).expect("release");
        assert!(
            wait_until(|| finish_entered.load(Ordering::SeqCst)),
            "the final pass never started"
        );
        assert_eq!(
            engine.holder_name(),
            "final-compute",
            "the stuck final released the engine mutex"
        );
        assert!(
            engine.try_lock("watchdog").is_none(),
            "the watchdog could take the engine mutex the Mac log could not"
        );
        let overlay = reset_abandoned_session(&control);
        assert_eq!(overlay.phase, DictationPhase::Idle);
        assert_eq!(overlay.error, RECOGNITION_TIMEOUT_NOTICE);
        assert_eq!(control.phase(), DictationPhase::Idle);
        assert!(!control.is_live());
        tx.send(press).expect("second press");
        assert!(
            wait_until(|| { results.lock().unwrap_or_else(|err| err.into_inner()).len() >= 2 }),
            "the press after the timeout stayed queued behind the stuck final"
        );
        let second = results.lock().unwrap_or_else(|err| err.into_inner())[1].clone();
        assert_eq!(second, RECOVERY_NOTICE);
        assert_eq!(
            control.phase(),
            DictationPhase::Idle,
            "recovery must not open another recording"
        );
        assert!(
            !finish_done.load(Ordering::SeqCst),
            "the stuck final returned before the next press was handled"
        );
        let _ = unblock_tx.send(());
        drop(tx);
        pump.join().expect("dictation pump");
    }

    fn late_paste(engine: &Engine, text: &str) -> (WhisperJob, WhisperRun) {
        let job = WhisperJob {
            backends: Arc::clone(&engine.backends),
            local: engine.backends.local_capture_job().map(Box::new),
            cleanup: Box::new(engine.backends.capture_cleanup()),
            backend_epoch: engine.backends.config_epoch(),
            chunk: chunk(),
            request: Box::new(AsrRequest {
                language_hint: Some("zh".into()),
                hotwords: Vec::new(),
                initial_prompt: None,
            }),
            model_id: "whisper-base".into(),
            search: engine.model_search(),
            history_id: Uuid::new_v4().to_string(),
            release_at: Instant::now(),
            press_ms: 1_000,
            voiced_ms: 400,
            peak_run_ms: 400,
            noise_floor_db: -55,
            final_started: Instant::now(),
            rolling_report: None,
        };
        let run = WhisperRun {
            report: Ok(DictateReport::Paste {
                transcript: smartvoice_asr::Transcript {
                    text: text.to_string(),
                    detected_language: Some("zh".into()),
                    segments: Vec::new(),
                },
                recovered: Vec::new(),
            }),
        };
        (job, run)
    }

    fn speech_fixture() -> AudioChunk {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../eval/fixtures/hello_smartvoice.wav");
        smartvoice_audio::load_wav(&path).expect("load speech fixture")
    }

    #[test]
    #[ignore = "requires installed SenseVoice weights and a minute-long SMARTVOICE_TEST_LONG_WAV with SMARTVOICE_TEST_LAST_PHRASE spoken only at the end"]
    fn sensevoice_live_preview_reaches_last_phrase_before_release() {
        let model = smartvoice_asr::sherpa::SENSEVOICE;
        let root = smartvoice_asr::file_present(
            &smartvoice_asr::find_model(model).unwrap(),
            &ModelSearch::from_env(None),
        )
        .unwrap()
        .0;
        let pcm = smartvoice_audio::load_wav(&PathBuf::from(
            std::env::var_os("SMARTVOICE_TEST_LONG_WAV").unwrap(),
        ))
        .unwrap();
        let phrase = std::env::var("SMARTVOICE_TEST_LAST_PHRASE").unwrap();
        assert!(pcm.duration_ms() >= 60_000 && !phrase.is_empty());
        let mut engine = Engine::open_with_secrets(
            unique_paths(),
            None,
            Arc::new(smartvoice_backend::MemorySecretStore::new()),
        )
        .unwrap();
        let mut settings = engine.settings.clone();
        settings.models_dir = Some(root.parent().unwrap().display().to_string());
        settings.model_id = model.into();
        settings.asr_backend = "sherpa_onnx".into();
        settings.language = Some("zh".into());
        settings.streaming_asr = true;
        engine.save_settings(settings).unwrap();
        engine
            .capture_mut()
            .set_vad_config(vad_config_from_settings(&engine.settings));
        engine.capture_mut().set_running_for_test(true);
        engine.arm_session();
        engine.start_rolling();
        engine.launch_rolling();

        let mut seen = [false; 3];
        let mut tail_at = None;
        let mut last = String::new();
        let started = Instant::now();
        for (i, frame) in pcm.pcm.chunks(1_600).enumerate() {
            engine.capture_mut().inject_16k_for_test(frame);
            let due = started + Duration::from_millis((i as u64 + 1) * 100);
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
            for event in engine.take_partials() {
                let text = event.locked + &event.tentative + &event.partial;
                if text != last {
                    seen[(event.elapsed_ms * 3 / pcm.duration_ms()).min(2) as usize] = true;
                    if text.contains(&phrase) {
                        tail_at.get_or_insert(event.elapsed_ms);
                    }
                    last = text;
                }
            }
        }
        engine.detach_rolling();
        engine.capture_mut().set_running_for_test(false);
        eprintln!(
            "preview during {} ms of speech: thirds={seen:?}, closing phrase at {tail_at:?} ms",
            pcm.duration_ms()
        );
        assert_eq!(seen, [true; 3], "live text stopped advancing");
        assert!(
            tail_at.is_some_and(|t| t >= pcm.duration_ms() * 2 / 3),
            "closing phrase missing from late drafts"
        );
    }

    #[test]
    fn silero_vad_config_detects_real_speech_fixture_in_core() {
        let mut engine = scripted(unique_paths(), "你好 SmartVoice");
        engine.settings.vad_engine = "auto".into();
        engine.settings.vad_threshold = 0.5;
        let cfg = vad_config_from_settings(&engine.settings);
        engine.capture_mut().set_vad_config(cfg);
        assert_eq!(engine.capture_mut().active_vad_engine(), "silero");

        let wav = speech_fixture();
        engine.capture_mut().set_running_for_test(true);
        engine.capture_mut().inject_16k_for_test(&wav.pcm);
        let snap = engine.capture_mut().speech_snapshot();
        assert_eq!(snap.vad_engine, "silero");
        assert!(
            snap.saw_speech,
            "Silero VAD should detect speech in fixture"
        );
    }
}

#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    pub(crate) fn test_engine() -> Engine {
        static N: AtomicU32 = AtomicU32::new(10_000);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "smartvoice-core-test-{}-sub-{}",
            std::process::id(),
            n
        ));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths {
            db_path: root.join("smartvoice.db"),
            settings_path: root.join("settings.json"),
            models_dir: root.join("models"),
            data_dir: root,
        };
        let secrets = Arc::new(smartvoice_backend::MemorySecretStore::default());
        let mut engine =
            Engine::open_with_secrets(paths, Some(ScriptedBackend { text: "ok".into() }), secrets)
                .expect("test engine");
        engine.settings.asr_warmup = false;
        engine
    }
}
