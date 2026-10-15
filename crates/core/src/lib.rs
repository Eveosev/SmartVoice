//! Pipeline facade used by the Tauri shell.
//!
//! hold hotkey → capture 16 kHz PCM → local whisper.cpp → insert text → history.

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use smartvoice_asr::{
    default_models_dir, ensure_model, listed_asr_models, resolve_initial_prompt,
    resolve_language_hint, status_for, AsrBackend, AsrRequest, ModelSearch, ModelSpec, ModelStatus,
    ScriptedBackend, WhisperCppBackend,
};
use smartvoice_audio::{list_input_devices, AudioCapture, AudioChunk, AudioDeviceInfo};
use smartvoice_hotkey::{HotkeyWatcher, KeyBinding};
use smartvoice_inject::{default_injector, Injector};
use smartvoice_kb::{apply_confidence_corrections, AsrSpan, CorrectionConfig, SurfaceEntry};
use smartvoice_llm::{
    builtin_prompt, compose_system_prompt, polish_chat, validate_polish, LlmMode, PolishCall,
    PolishMode,
};
use smartvoice_storage::{
    is_plaintext_sqlite, AppSettings, Database, HistoryRecord, KeyStore, OsKeyStore,
};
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
    /// Set when the on-disk database could not be opened (missing key).
    /// Dictation still runs, but history is not written to the encrypted file.
    pub startup_notice: Option<String>,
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
        let settings = AppSettings::load(&paths.settings_path);
        let (db, startup_notice) = open_database(&paths.db_path)?;
        Ok(Self {
            settings,
            paths,
            db,
            capture: AudioCapture::new(),
            injector: default_injector(),
            phase: DictationPhase::Idle,
            scripted,
            startup_notice,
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
        let settings = settings.normalized();
        if !self.db.is_persistent()
            && settings.encrypt_local_data != self.settings.encrypt_local_data
        {
            return Err(CoreError::Storage(
                smartvoice_storage::StorageError::Keychain(
                    "本地数据库没有打开（钥匙串里没有密钥）。加密开关未改变，文件保持原样。".into(),
                ),
            ));
        }
        let prev = self.settings.clone();
        let want = settings.encrypt_local_data;
        let have = self.db.is_encrypted();
        if want && !have {
            self.db.enable_encryption(&OsKeyStore)?;
        } else if !want && have {
            self.db.disable_encryption(&OsKeyStore)?;
        }
        self.settings = settings;
        if let Err(err) = self.settings.save(&self.paths.settings_path) {
            if want && !have {
                let _ = self.db.disable_encryption(&OsKeyStore);
            } else if !want && have {
                let _ = self.db.enable_encryption(&OsKeyStore);
            }
            self.settings = prev;
            return Err(err.into());
        }
        Ok(())
    }

    pub fn list_history(&self, limit: u32) -> Result<Vec<HistoryRecord>, CoreError> {
        Ok(self.db.list_history(limit)?)
    }

    pub fn dictation_debug(
        &self,
        history_id: &str,
    ) -> Result<Option<serde_json::Value>, CoreError> {
        let Some(payload) = self.db.get_debug(history_id)? else {
            return Ok(None);
        };
        let mut value: serde_json::Value = serde_json::from_str(&payload)
            .unwrap_or_else(|_| serde_json::json!({ "validation": "调试记录无法解析" }));
        if let Some(obj) = value.as_object_mut() {
            obj.insert("history_id".into(), serde_json::json!(history_id));
        }
        Ok(Some(value))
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

    /// Hotkey events are delivered off the CGEventTap thread. Do not call TSM
    /// or `UCKeyTranslate` from here — macOS asserts if that leaves the main thread.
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
        let started = Instant::now();
        let asr_started = Instant::now();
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
        let asr_ms = elapsed_ms(asr_started);
        let original = transcript.text.trim().to_string();
        let mut text = original.clone();

        let retrieve_started = Instant::now();
        let mut rewrite_plan = serde_json::json!({ "enabled": false, "ops": [] });
        if self.settings.asr_confidence_weighting {
            let entries = correction_entries(&self.db);
            let spans: Vec<AsrSpan> = transcript
                .tokens
                .iter()
                .map(|token| AsrSpan {
                    start: token.start,
                    end: token.end,
                    prob: token.prob,
                })
                .collect();
            let cfg = CorrectionConfig {
                enabled: true,
                fuzzy_threshold: self.settings.asr_fuzzy_threshold,
                low_conf_below: self.settings.asr_low_conf_below,
                low_conf_delta: self.settings.asr_low_conf_fuzzy_delta,
                min_fuzzy_score: 0.75,
                ..CorrectionConfig::default()
            };
            let outcome = apply_confidence_corrections(&text, &spans, &entries, &cfg);
            rewrite_plan = serde_json::json!({
                "enabled": true,
                "ops": outcome.plan,
            });
            text = outcome.text;
        }
        let retrieve_ms = elapsed_ms(retrieve_started);

        let mut prompt_sent = String::new();
        let mut cards_injected = Vec::new();
        let mut llm_output = String::new();
        let mut validation = "未启用润色".to_string();
        let mut polish_ms = 0u64;
        let mut validate_ms = 0u64;
        if self.settings.polish_enabled {
            let entries = correction_entries(&self.db);
            let (lines, descriptions) = cards_for_prompt(&text, &entries);
            cards_injected = lines.clone();
            let mode = PolishMode::parse(&self.settings.polish_mode);
            prompt_sent = compose_system_prompt(mode, builtin_prompt(LlmMode::Polish), &lines);
            let polish_started = Instant::now();
            match polish_chat(&PolishCall {
                endpoint: self.settings.polish_endpoint.clone(),
                model: self.settings.polish_model.clone(),
                timeout_secs: u64::from(self.settings.polish_timeout_secs),
                temperature: self.settings.polish_temperature,
                system_prompt: prompt_sent.clone(),
                transcript: text.clone(),
            }) {
                Ok(out) => {
                    polish_ms = elapsed_ms(polish_started);
                    llm_output = out.text;
                    let validate_started = Instant::now();
                    let verdict = validate_polish(&text, &llm_output, &descriptions);
                    validate_ms = elapsed_ms(validate_started);
                    if verdict.accepted {
                        text = llm_output.trim().to_string();
                        validation = format!("通过：{}", verdict.reason);
                    } else {
                        validation = verdict.reason;
                    }
                }
                Err(err) => {
                    polish_ms = elapsed_ms(polish_started);
                    validation = format!("失败并回退原文：{err}");
                }
            }
        }

        let injected = if text.is_empty() {
            false
        } else {
            self.injector.insert_text(&text).is_ok()
        };
        let rec = HistoryRecord {
            id: Uuid::new_v4().to_string(),
            mode: "voice_transcript".into(),
            refined_text: text.clone(),
            transcript: original.clone(),
            duration_ms: chunk.duration_ms(),
            audio_path: None,
            model: Some(self.settings.model_id.clone()),
            created_at: now_secs(),
        };
        self.db.insert_history(&rec)?;
        let payload = serde_json::json!({
            "original_transcript": original,
            "rewrite_plan": rewrite_plan,
            "prompt_sent": prompt_sent,
            "cards_injected": cards_injected,
            "llm_output": llm_output,
            "validation": validation,
            "latency_ms": {
                "asr": asr_ms,
                "retrieve": retrieve_ms,
                "polish": polish_ms,
                "validate": validate_ms,
                "total": elapsed_ms(started),
            }
        });
        if let Ok(json) = serde_json::to_string(&payload) {
            let _ = self.db.put_debug(&rec.id, &json);
        }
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

fn open_database(path: &Path) -> Result<(Database, Option<String>), CoreError> {
    if !path.exists() || is_plaintext_sqlite(path) {
        return Ok((Database::open(path)?, None));
    }
    let keys = OsKeyStore;
    match keys.load_key() {
        Ok(Some(key)) => match Database::open_encrypted(path, &key) {
            Ok(db) => Ok((db, None)),
            Err(err) => Ok((
                Database::open_in_memory()?,
                Some(format!(
                    "无法用钥匙串密钥打开已加密的数据库（{err}）。文件未改动，本次历史不会写入该文件。"
                )),
            )),
        },
        Ok(None) => Ok((
            Database::open_in_memory()?,
            Some(
                "数据库已加密，但系统钥匙串里没有密钥。文件保持加密，本次历史不会写入该文件。"
                    .into(),
            ),
        )),
        Err(err) => Ok((
            Database::open_in_memory()?,
            Some(format!(
                "{err}。数据库保持加密，本次未打开本地库。"
            )),
        )),
    }
}

fn elapsed_ms(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn correction_entries(db: &Database) -> Vec<SurfaceEntry> {
    db.list_correction_surfaces()
        .unwrap_or_default()
        .into_iter()
        .map(|surface| SurfaceEntry {
            card_id: surface.card_id,
            canonical: surface.canonical,
            surface: surface.surface,
            description: surface.description,
            recent_hits: 0,
        })
        .collect()
}

fn cards_for_prompt(text: &str, entries: &[SurfaceEntry]) -> (Vec<String>, Vec<String>) {
    let mut lines = Vec::new();
    let mut descriptions = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for entry in entries {
        let hit = |needle: &str| needle.chars().count() >= 2 && text.contains(needle);
        if !hit(&entry.surface) && !hit(&entry.canonical) {
            continue;
        }
        if !seen.insert(entry.card_id.clone()) {
            continue;
        }
        if lines.len() >= 5 {
            break;
        }
        let line = if entry.description.is_empty() {
            format!("- {}", entry.canonical)
        } else {
            format!("- {}：{}", entry.canonical, entry.description)
        };
        lines.push(line);
        if entry.description.chars().count() >= 8 {
            descriptions.push(entry.description.clone());
        }
    }
    (lines, descriptions)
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
        let mut engine =
            Engine::open_with_paths(paths, Some(ScriptedBackend::new("hello from test"))).unwrap();
        let chunk = AudioChunk {
            sample_rate_hz: 16_000,
            channels: 1,
            pcm: vec![0; 1600],
        };
        let out = engine.transcribe_chunk(chunk, |_, _| {}).unwrap();
        assert_eq!(out.record.transcript, "hello from test");
        assert_eq!(out.record.refined_text, "hello from test");
        let hist = engine.list_history(10).unwrap();
        assert_eq!(hist.len(), 1);
        let debug = engine.dictation_debug(&out.record.id).unwrap().unwrap();
        assert_eq!(debug["validation"], "未启用润色");
        assert_eq!(debug["rewrite_plan"]["enabled"], false);
        assert_eq!(debug["prompt_sent"], "");
    }

    #[test]
    fn experimental_defaults_are_off() {
        let settings = Settings::default();
        assert!(!settings.encrypt_local_data);
        assert!(!settings.asr_confidence_weighting);
        assert!(!settings.polish_enabled);
        assert_eq!(settings.polish_timeout_secs, 3);
        assert!((settings.polish_temperature - 0.2).abs() < 1e-6);
        assert_eq!(settings.polish_mode, "light_polish");
        assert!((settings.asr_fuzzy_threshold - 0.75).abs() < 1e-6);
    }

    #[test]
    fn polish_failure_keeps_transcript() {
        let paths = unique_paths();
        let mut engine =
            Engine::open_with_paths(paths, Some(ScriptedBackend::new("原文不动"))).unwrap();
        let mut settings = engine.settings.clone();
        settings.polish_enabled = true;
        settings.polish_endpoint = "http://127.0.0.1:9".into();
        settings.polish_timeout_secs = 1;
        settings.polish_model = "missing".into();
        engine.save_settings(settings).unwrap();
        let chunk = AudioChunk {
            sample_rate_hz: 16_000,
            channels: 1,
            pcm: vec![0; 160],
        };
        let out = engine.transcribe_chunk(chunk, |_, _| {}).unwrap();
        assert_eq!(out.record.transcript, "原文不动");
        assert_eq!(out.record.refined_text, "原文不动");
        let debug = engine.dictation_debug(&out.record.id).unwrap().unwrap();
        let validation = debug["validation"].as_str().unwrap_or("");
        assert!(
            validation.contains("回退") || validation.contains("失败"),
            "{validation}"
        );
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
