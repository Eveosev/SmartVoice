//! Pipeline facade used by the Tauri shell.
//!
//! hold hotkey → capture 16 kHz PCM → local whisper.cpp → insert text → history.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use smartvoice_asr::{
    default_models_dir, ensure_model, listed_asr_models, resolve_initial_prompt,
    resolve_language_hint, status_for, AsrBackend, AsrRequest, ModelSearch, ModelSpec, ModelStatus,
    ScriptedBackend, WhisperCppBackend,
};
use smartvoice_audio::{list_input_devices, AudioCapture, AudioChunk, AudioDeviceInfo};
use smartvoice_hotkey::{HotkeyWatcher, KeyBinding};
use smartvoice_inject::{default_injector, Injector};
use smartvoice_storage::{AppSettings, Database, HistoryRecord};
use thiserror::Error;
use uuid::Uuid;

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
}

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
    db: Database,
    capture: AudioCapture,
    injector: Box<dyn Injector>,
    phase: DictationPhase,
    scripted: Option<ScriptedBackend>,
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
        let db = Database::open(&paths.db_path)?;
        let settings = AppSettings::load(&paths.settings_path);
        Ok(Self {
            settings,
            paths,
            db,
            capture: AudioCapture::new(),
            injector: default_injector(),
            phase: DictationPhase::Idle,
            scripted,
        })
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
        self.settings = settings;
        self.settings.save(&self.paths.settings_path)?;
        Ok(())
    }

    pub fn list_history(&self, limit: u32) -> Result<Vec<HistoryRecord>, CoreError> {
        Ok(self.db.list_history(limit)?)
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
        mut on_progress: impl FnMut(u64, Option<u64>),
    ) -> Result<PathBuf, CoreError> {
        self.phase = DictationPhase::Downloading {
            received: 0,
            total: None,
        };
        let search = self.model_search();
        let result = ensure_model(&self.settings.model_id, &search, |r, t| {
            on_progress(r, t);
        });
        self.phase = DictationPhase::Idle;
        Ok(result?)
    }

    pub fn begin_dictation(&mut self) -> Result<(), CoreError> {
        if !matches!(self.phase, DictationPhase::Idle) {
            return Err(CoreError::AlreadyRecording);
        }
        self.capture
            .start_on(self.settings.mic_device_id.as_deref())?;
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
        self.phase = DictationPhase::Idle;
        outcome
    }

    pub fn transcribe_chunk(
        &mut self,
        chunk: AudioChunk,
        on_download: impl FnMut(u64, Option<u64>),
    ) -> Result<DictationOutcome, CoreError> {
        let transcript = if let Some(scripted) = &self.scripted {
            scripted.transcribe(&chunk, &AsrRequest::default())?
        } else {
            let model_path =
                ensure_model(&self.settings.model_id, &self.model_search(), on_download)?;
            let asr = WhisperCppBackend::open(&model_path)?;
            asr.transcribe(
                &chunk,
                &AsrRequest {
                    language_hint: resolve_language_hint(self.settings.language.as_deref()),
                    hotwords: vec![],
                    initial_prompt: resolve_initial_prompt(self.settings.language.as_deref()),
                },
            )?
        };
        let text = transcript.text.trim().to_string();
        let injected = if text.is_empty() {
            false
        } else {
            self.injector.insert_text(&text).is_ok()
        };
        let rec = HistoryRecord {
            id: Uuid::new_v4().to_string(),
            mode: "voice_transcript".into(),
            refined_text: text.clone(),
            transcript: text,
            duration_ms: chunk.duration_ms(),
            audio_path: None,
            model: Some(self.settings.model_id.clone()),
            created_at: now_secs(),
        };
        self.db.insert_history(&rec)?;
        Ok(DictationOutcome {
            record: rec,
            injected,
        })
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
