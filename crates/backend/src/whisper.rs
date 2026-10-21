//! In-process whisper.cpp adapter. Inference still goes through `WhisperCppBackend`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;

use smartvoice_asr::{
    file_present, find_model, looks_like_whisper_model, AsrBackend as LegacyAsr, AsrError,
    ModelSearch, WhisperCppBackend,
};
use smartvoice_audio::AudioChunk;

use crate::error::BackendError;
use crate::traits::{AsrBackend, AsrCaps, BackendHealth, PrepareOpts, StreamCap};
use crate::types::{AsrRequest, AsrResult, BackendId, BackendKind, BackendState, Segment, Timings};

pub fn whisper_caps() -> AsrCaps {
    AsrCaps {
        hotwords: true,
        prompt: true,
        languages: vec!["zh".into(), "en".into(), "auto".into()],
        stream: StreamCap::None,
    }
}

/// First non-empty ggml file in `ModelSearch` order.
///
/// This does not hash. Dictation still calls `ensure_model`, which keeps the
/// size / sha checks and the download fallback.
pub fn first_present_ggml(model_id: &str, search: &ModelSearch) -> Option<PathBuf> {
    let spec = find_model(model_id)?;
    file_present(&spec, search).map(|(path, _)| path)
}

pub fn ggml_present(model_id: &str, search: &ModelSearch) -> bool {
    first_present_ggml(model_id, search).is_some()
}

fn non_empty_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && meta.len() > 0)
        .unwrap_or(false)
}

/// Rebuild the request whisper.cpp already understands.
///
/// `"auto"` and `""` become `language_hint: None`, which is what the current
/// whisper runner treats as auto-detect.
pub fn legacy_asr_request(req: &AsrRequest) -> smartvoice_asr::AsrRequest {
    let _ = (req.deadline, req.session_id);
    smartvoice_asr::AsrRequest {
        language_hint: match req.language.as_str() {
            "" | "auto" => None,
            lang => Some(lang.to_string()),
        },
        hotwords: req.hotwords.clone(),
        initial_prompt: req.initial_prompt.clone(),
    }
}

pub struct WhisperInProc {
    id: BackendId,
    model_id: String,
    path: Arc<Mutex<Option<PathBuf>>>,
    runtime: WhisperCppBackend,
}

impl WhisperInProc {
    pub fn new(model_id: &str) -> Self {
        Self {
            id: BackendId::new(BackendKind::WhisperInproc, model_id),
            model_id: model_id.to_string(),
            path: Arc::new(Mutex::new(None)),
            runtime: WhisperCppBackend::unconfigured(),
        }
    }

    pub fn path_cell(&self) -> Arc<Mutex<Option<PathBuf>>> {
        Arc::clone(&self.path)
    }

    fn path_snapshot(&self) -> Option<PathBuf> {
        self.path
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }
}

#[async_trait]
impl AsrBackend for WhisperInProc {
    fn id(&self) -> &BackendId {
        &self.id
    }

    fn kind(&self) -> BackendKind {
        BackendKind::WhisperInproc
    }

    fn capabilities(&self) -> AsrCaps {
        whisper_caps()
    }

    fn resolves_models(&self) -> bool {
        true
    }

    async fn health(&self) -> BackendHealth {
        let ready = self
            .path_snapshot()
            .as_ref()
            .map(|path| non_empty_file(path))
            .unwrap_or(false);
        BackendHealth {
            state: if ready {
                BackendState::Ready
            } else {
                BackendState::Unconfigured
            },
            progress: None,
            eta_ms: None,
            error: None,
        }
    }

    async fn prepare(&self, opts: PrepareOpts) -> Result<(), BackendError> {
        let Some(path) = self.path_snapshot() else {
            return Ok(());
        };
        // Dummy catalog files and unfinished downloads must not enter whisper_init.
        if !looks_like_whisper_model(&path) {
            return Ok(());
        }
        self.runtime.activate(&path, opts.warmup)?;
        Ok(())
    }

    async fn transcribe(&self, req: AsrRequest) -> Result<AsrResult, BackendError> {
        let Some(path) = self.path_snapshot() else {
            return Err(AsrError::ModelMissing(self.model_id.clone()).into());
        };
        let legacy = legacy_asr_request(&req);
        let audio = AudioChunk {
            sample_rate_hz: req.sample_rate,
            channels: 1,
            pcm: req.pcm_i16.to_vec(),
        };
        let started = Instant::now();
        self.runtime.activate(&path, false)?;
        let transcript = LegacyAsr::transcribe(&self.runtime, &audio, &legacy)?;
        let asr_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(AsrResult {
            text: transcript.text,
            detected_language: transcript.detected_language,
            segments: transcript
                .segments
                .into_iter()
                .map(|segment| Segment {
                    text: segment.text,
                    stable: segment.stable,
                    start_ms: segment.start_ms,
                    end_ms: segment.end_ms,
                })
                .collect(),
            backend_id: self.id.as_str().to_string(),
            used_fallback: false,
            timings: Timings {
                asr_ms,
                ..Timings::default()
            },
        })
    }

    async fn unload(&self) -> Result<(), BackendError> {
        let live = self.runtime.session_held();
        self.runtime.unload_context();
        if !live {
            *self.path.lock().unwrap_or_else(|err| err.into_inner()) = None;
        }
        Ok(())
    }

    fn set_session_live(&self, live: bool) {
        if live {
            self.runtime.hold_session();
        } else {
            self.runtime.release_session();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_on;
    use crate::traits::PrepareReason;
    use smartvoice_asr::ModelSource;

    fn search_at(root: &std::path::Path) -> ModelSearch {
        ModelSearch {
            env_dir: Some(root.join("env")),
            settings_dir: Some(root.join("settings")),
            platform_dir: root.join("Library/Caches/smartvoice/models"),
            xdg_dir: root.join(".cache/smartvoice/models"),
        }
    }

    fn place_model(dir: &Path, bytes: &[u8]) -> PathBuf {
        let folder = dir.join("whisper-base");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("ggml-base.bin");
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn presence_follows_env_settings_platform_xdg_and_skips_empty_files() {
        let root = std::env::temp_dir().join(format!(
            "smartvoice-ggml-order-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let search = search_at(&root);
        let sources: Vec<_> = search
            .candidates()
            .into_iter()
            .map(|(source, _)| source)
            .collect();
        assert_eq!(
            sources,
            vec![
                ModelSource::Env,
                ModelSource::Settings,
                ModelSource::Platform,
                ModelSource::Xdg
            ]
        );

        write(
            search.env_dir.as_ref().unwrap(),
            "ggml-base.bin",
            b"loose-env",
        );
        place_model(search.env_dir.as_ref().unwrap(), b"");
        place_model(search.settings_dir.as_ref().unwrap(), b"ok");
        let found = first_present_ggml("whisper-base", &search).unwrap();
        assert_eq!(std::fs::read(&found).unwrap(), b"ok");
        assert!(found.ends_with("whisper-base/ggml-base.bin"));
        assert!(found.starts_with(search.settings_dir.as_ref().unwrap()));

        std::fs::remove_dir_all(&root).unwrap();
        let search = search_at(&root);
        place_model(&search.platform_dir, b"");
        place_model(&search.xdg_dir, b"cached");
        let found = first_present_ggml("whisper-base", &search).unwrap();
        assert_eq!(std::fs::read(&found).unwrap(), b"cached");
        assert!(found.starts_with(&search.xdg_dir));

        place_model(search.env_dir.as_ref().unwrap(), b"from-env");
        let found = first_present_ggml("whisper-base", &search).unwrap();
        assert_eq!(std::fs::read(&found).unwrap(), b"from-env");
        assert!(found.starts_with(search.env_dir.as_ref().unwrap()));
        assert!(first_present_ggml("not-a-model", &search).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn caps_reserve_stream_and_unbound_model_does_not_open_whisper() {
        let backend = WhisperInProc::new("whisper-base");
        let caps = backend.capabilities();
        assert!(caps.hotwords && caps.prompt);
        assert_eq!(caps.stream, StreamCap::None);
        assert!(caps.languages.iter().any(|lang| lang == "zh"));
        assert!(backend.resolves_models());
        assert_eq!(backend.id().as_str(), "whisper_inproc:whisper-base");
        let err = block_on(backend.transcribe(AsrRequest {
            pcm_i16: Arc::<[i16]>::from(vec![0_i16; 8].as_slice()),
            sample_rate: 16_000,
            language: "zh".into(),
            initial_prompt: Some("以下是简体中文的句子。".into()),
            hotwords: vec!["通富微电".into()],
            deadline: Instant::now(),
            session_id: uuid::Uuid::nil(),
        }))
        .unwrap_err();
        assert!(matches!(err, BackendError::Asr(AsrError::ModelMissing(_))));
        block_on(backend.prepare(PrepareOpts {
            reason: PrepareReason::User,
            warmup: false,
        }))
        .unwrap();
    }
}
