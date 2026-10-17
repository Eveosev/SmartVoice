//! Pipeline facade used by the Tauri shell.
//!
//! hold hotkey → capture 16 kHz PCM → local whisper.cpp → insert text → history.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use smartvoice_asr::{
    build_initial_prompt, default_models_dir, listed_asr_models, resolve_language_hint, status_for,
    AsrBackend, AsrRequest, ModelSearch, ModelSpec, ModelStatus, ScriptedBackend,
};
use smartvoice_audio::{list_input_devices, AudioCapture, AudioChunk, AudioDeviceInfo};
use smartvoice_backend::BackendManager;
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

pub use smartvoice_backend::{
    detect_hardware, BackendKind, BackendState, BackendStatus, HardwareInfo, Role, StatusListener,
    STATUS_EVENT,
};
pub use smartvoice_hotkey::{
    known_key_names, HotkeyAction, HotkeyError, HotkeyEvent, KeyEventKind,
};
pub use smartvoice_storage::AppSettings as Settings;

pub const APP_NAME: &str = "SmartVoice";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DictationOutcome {
    pub record: HistoryRecord,
    pub injected: bool,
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
    capture: AudioCapture,
    injector: Box<dyn Injector>,
    phase: DictationPhase,
    scripted: Option<ScriptedBackend>,
    session_ctx: ContextSnapshot,
    session_hotwords: HotwordSet,
    session_live: bool,
    /// Last request passed to ASR. Read by tests; also useful when tracing a session.
    #[allow(dead_code)]
    last_asr: Option<AsrRequest>,
    backends: BackendManager,
}

impl Engine {
    pub fn open() -> Result<Self, CoreError> {
        let paths = Paths::resolve();
        Self::open_with_paths(paths, None)
    }

    pub fn open_with_paths(
        paths: Paths,
        scripted: Option<ScriptedBackend>,
    ) -> Result<Self, CoreError> {
        let db = smartvoice_storage::Database::open(&paths.db_path)?;
        let kb = KbStore::open(db)?;
        let settings = AppSettings::load(&paths.settings_path);
        let backends = BackendManager::from_settings(
            &settings.model_id,
            settings.llm_enabled,
            &settings.llm_base_url,
            &settings.llm_model,
        );
        let engine = Self {
            settings,
            paths,
            kb,
            capture: AudioCapture::new(),
            injector: default_injector(),
            phase: DictationPhase::Idle,
            scripted,
            session_ctx: ContextSnapshot::default(),
            session_hotwords: HotwordSet::default(),
            session_live: false,
            last_asr: None,
            backends,
        };
        engine.backends.refresh_initial(&engine.model_search());
        Ok(engine)
    }

    pub fn phase(&self) -> DictationPhase {
        self.phase.clone()
    }

    pub fn hotkey_binding(&self) -> KeyBinding {
        KeyBinding {
            action: HotkeyAction::Dictation,
            key: self.settings.hotkey.clone(),
            hold_to_talk: self.settings.hold_to_talk,
        }
    }

    pub fn save_settings(&mut self, settings: AppSettings) -> Result<(), CoreError> {
        let asr_changed = self.settings.model_id != settings.model_id
            || self.settings.models_dir != settings.models_dir;
        let llm_changed = self.settings.llm_enabled != settings.llm_enabled
            || self.settings.llm_base_url != settings.llm_base_url
            || self.settings.llm_model != settings.llm_model;
        self.settings = settings;
        self.settings.save(&self.paths.settings_path)?;
        self.backends.apply_settings(
            &smartvoice_backend::SettingsPatch {
                asr_model: &self.settings.model_id,
                asr_changed,
                llm_enabled: self.settings.llm_enabled,
                llm_endpoint: &self.settings.llm_base_url,
                llm_model: &self.settings.llm_model,
                llm_changed,
            },
            &self.model_search(),
        );
        Ok(())
    }

    pub fn list_history(&self, limit: u32) -> Result<Vec<HistoryRecord>, CoreError> {
        Ok(self.kb.db().list_history(limit)?)
    }

    pub fn list_cards(&self, q: CardQuery) -> Result<Vec<EntityCard>, CoreError> {
        Ok(self.kb.list_cards(q)?)
    }

    pub fn upsert_card(&mut self, card: EntityCard) -> Result<EntityCard, CoreError> {
        Ok(self.kb.upsert_card(card)?)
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
        Ok(self.kb.delete_card(id)?)
    }

    pub fn import_cards_csv(&mut self, csv: &str) -> Result<ImportReport, CoreError> {
        Ok(self.kb.import_csv(csv)?)
    }

    pub fn export_cards_csv(&self) -> Result<String, CoreError> {
        Ok(self.kb.export_csv()?)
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
        Ok(self.kb.add_term(surface, card_id)?)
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

    fn model_search(&self) -> ModelSearch {
        let mut search = ModelSearch::from_env(self.settings.models_dir.as_deref());
        // Engine paths.models_dir is the platform/download dest for this process
        // (may be overridden by SMARTVOICE_DATA_DIR tests).
        if search.env_dir.is_none() {
            search.platform_dir = self.paths.models_dir.clone();
        }
        search
    }

    pub fn model_status(&self) -> Result<ModelStatus, CoreError> {
        Ok(status_for(&self.settings.model_id, &self.model_search())?)
    }

    pub fn ensure_model(
        &mut self,
        on_progress: impl FnMut(u64, Option<u64>),
    ) -> Result<PathBuf, CoreError> {
        self.phase = DictationPhase::Downloading {
            received: 0,
            total: None,
        };
        let search = self.model_search();
        let mut on_progress = on_progress;
        let result = self
            .backends
            .fetch_model(&self.settings.model_id, &search, &mut on_progress);
        if result.is_ok() {
            self.backends.note_asr_success();
        }
        self.phase = DictationPhase::Idle;
        result.map_err(Into::into)
    }

    pub fn begin_dictation(&mut self) -> Result<(), CoreError> {
        if !matches!(self.phase, DictationPhase::Idle) {
            return Err(CoreError::AlreadyRecording);
        }
        self.capture
            .start_on(self.settings.mic_device_id.as_deref())?;
        // Hotword selection stays on the dictation worker, never on the hotkey tap thread.
        self.session_ctx = self.current_context();
        self.session_hotwords = match self.kb.select_hotwords(&self.session_ctx) {
            Ok(hotwords) => hotwords,
            Err(err) => {
                let _ = self.capture.stop();
                return Err(err.into());
            }
        };
        self.session_live = true;
        self.phase = DictationPhase::Recording;
        Ok(())
    }

    pub fn finish_dictation(
        &mut self,
        on_download: impl FnMut(u64, Option<u64>),
    ) -> Result<DictationOutcome, CoreError> {
        if !matches!(self.phase, DictationPhase::Recording) {
            if self.capture.is_running() {
                let _ = self.capture.stop();
            }
            return Err(CoreError::NotRecording);
        }
        let chunk = self.capture.stop()?;
        self.phase = DictationPhase::Transcribing;
        let outcome = self.transcribe_chunk(chunk, on_download);
        self.session_live = false;
        self.phase = DictationPhase::Idle;
        outcome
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
        let transcript = if let Some(scripted) = &self.scripted {
            scripted.transcribe(&chunk, &request)?
        } else {
            let mut on_download = on_download;
            self.backends.transcribe_capture(
                &chunk,
                &request,
                &self.settings.model_id,
                &self.model_search(),
                &mut on_download,
            )?
        };
        let raw = transcript.text.trim().to_string();
        let outcome = self.kb.retrieve(
            &smartvoice_kb::Transcript {
                text: raw.clone(),
                detected_language: transcript.detected_language.clone(),
                token_conf: Vec::new(),
            },
            &ctx,
        )?;
        let mut text = if raw.is_empty() {
            String::new()
        } else {
            apply_rewrite(&raw, &outcome.rewrite)
        };
        if self.settings.llm_enabled && !text.is_empty() {
            text = self.polish_or_keep(&text, &outcome);
        }
        let password = matches!(self.injector.probe_focus(), Ok(FocusKind::Password));
        let injected = if text.is_empty() || password {
            false
        } else {
            self.injector.insert_text(&text).is_ok()
        };
        let applied: Vec<String> = outcome
            .log
            .iter()
            .filter(|row| row.action == "rewrite" || row.action == "inject")
            .map(|row| row.card_id.clone())
            .collect();
        if !applied.is_empty() {
            let _ = self.kb.record_applied(&applied);
        }
        let rec = HistoryRecord {
            id: Uuid::new_v4().to_string(),
            mode: "voice_transcript".into(),
            transcript: raw,
            refined_text: text,
            duration_ms: chunk.duration_ms(),
            audio_path: None,
            model: Some(self.settings.model_id.clone()),
            created_at: now_secs(),
        };
        self.kb.db().insert_history(&rec)?;
        let mut log = outcome.log;
        for row in &mut log {
            row.history_id = rec.id.clone();
        }
        self.kb.insert_retrieval_log(&log)?;
        Ok(DictationOutcome {
            record: rec,
            injected,
        })
    }

    fn hotwords_for_turn(&mut self) -> Result<(ContextSnapshot, HotwordSet), CoreError> {
        if self.session_live {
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
        self.backends.sync_llm(
            self.settings.llm_enabled,
            &self.settings.llm_base_url,
            &self.settings.llm_model,
        );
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

    pub fn publish_backend_status(&self) {
        self.backends.refresh_initial(&self.model_search());
    }

    pub fn backend_prepare(&self, role: Role) -> Result<(), CoreError> {
        self.backends
            .prepare(role, &self.model_search())
            .map_err(Into::into)
    }

    pub fn backend_unload(&self, role: Role) -> Result<(), CoreError> {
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
    use std::sync::atomic::{AtomicU32, Ordering};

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
        assert_eq!(out.record.refined_text, "明天和通富微电开会");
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
        assert_eq!(llm.model.as_deref(), Some("qwen2.5:3b"));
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
            assert_eq!(st.path, engine.paths.models_dir.join("ggml-base.bin"));
            assert_eq!(st.source, smartvoice_asr::ModelSource::Missing);
        }
    }
}
