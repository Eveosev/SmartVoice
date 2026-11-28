//! In-process whisper.cpp adapter. Inference still goes through `WhisperCppBackend`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;

use smartvoice_asr::{
    file_present, find_model, looks_like_whisper_model, AsrBackend as LegacyAsr, AsrError,
    ModelSearch, WhisperCppBackend,
};
use smartvoice_audio::AudioChunk;

use crate::error::BackendError;
use crate::rolling::RollingStream;
use crate::stream::{AsrStream, StreamConfig};
use crate::traits::{AsrBackend, AsrCaps, BackendHealth, PrepareOpts, StreamCap};
use crate::types::{AsrRequest, AsrResult, BackendId, BackendKind, BackendState, Segment, Timings};

pub fn whisper_caps() -> AsrCaps {
    AsrCaps {
        hotwords: true,
        prompt: true,
        languages: vec!["zh".into(), "en".into(), "auto".into()],
        stream: StreamCap::Rolling,
    }
}

/// First non-empty ggml file in `ModelSearch` order.
///
/// This does not hash. Dictation still calls `ensure_model`, which keeps the
/// size / sha checks and the download fallback.
pub fn first_present_ggml(model_id: &str, search: &ModelSearch) -> Option<PathBuf> {
    let spec = find_model(model_id)?;
    if spec.family != "whisper.cpp" {
        return None;
    }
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
    /// Swapped for a fresh backend when a Metal graph never returns. The
    /// in-flight call keeps the previous `Arc`; dropping it would `whisper_free`
    /// inside that graph.
    runtime: Mutex<Arc<WhisperCppBackend>>,
    /// Draft context kept until this backend is dropped. Release must not be
    /// the thing that calls `ggml_metal_free`.
    draft: Mutex<Option<(PathBuf, Arc<WhisperCppBackend>)>>,
    /// Default true until settings apply the catalog table.
    final_gpu: AtomicBool,
    draft_gpu: AtomicBool,
    retired: AtomicBool,
}

/// Contexts abandoned mid-`whisper_full`. Never dropped: `whisper_free` during
/// a live Metal graph is the hang this slot exists to avoid.
fn parked_backends() -> &'static Mutex<Vec<Arc<WhisperCppBackend>>> {
    static PARKED: Mutex<Vec<Arc<WhisperCppBackend>>> = Mutex::new(Vec::new());
    &PARKED
}

fn park_abandoned(backend: Arc<WhisperCppBackend>) {
    parked_backends()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push(backend);
}

impl WhisperInProc {
    pub fn new(model_id: &str) -> Self {
        Self {
            id: BackendId::new(BackendKind::WhisperInproc, model_id),
            model_id: model_id.to_string(),
            path: Arc::new(Mutex::new(None)),
            runtime: Mutex::new(Arc::new(WhisperCppBackend::unconfigured())),
            draft: Mutex::new(None),
            final_gpu: AtomicBool::new(true),
            draft_gpu: AtomicBool::new(true),
            retired: AtomicBool::new(false),
        }
    }

    fn runtime(&self) -> Arc<WhisperCppBackend> {
        Arc::clone(&self.runtime.lock().unwrap_or_else(|err| err.into_inner()))
    }

    /// The draft model for `path`, created once and reused for every press.
    fn resident_draft(&self, path: &Path) -> Arc<WhisperCppBackend> {
        let mut slot = self.draft.lock().unwrap_or_else(|err| err.into_inner());
        if let Some((loaded, backend)) = slot.as_ref() {
            if loaded == path {
                return Arc::clone(backend);
            }
        }
        let backend = Arc::new(WhisperCppBackend::unconfigured());
        backend.set_role("draft");
        backend.set_uses_gpu(self.draft_gpu.load(Ordering::SeqCst));
        backend.set_desired(path);
        let previous = slot.replace((path.to_path_buf(), Arc::clone(&backend)));
        drop(slot);
        if let Some((_, old)) = previous {
            // Freeing waits on the GPU permit. Do that off the caller so a
            // model switch cannot sit on the engine lock during `whisper_free`.
            std::thread::Builder::new()
                .name("smartvoice-draft-release".into())
                .spawn(move || drop(old))
                .ok();
        }
        backend
    }

    #[cfg(test)]
    fn draft_refs(&self, path: &Path) -> usize {
        self.draft
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .as_ref()
            .filter(|(loaded, _)| loaded == path)
            .map(|(_, backend)| Arc::strong_count(backend))
            .unwrap_or(0)
    }

    #[cfg(test)]
    fn draft_ptr(&self, path: &Path) -> usize {
        self.draft
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .as_ref()
            .filter(|(loaded, _)| loaded == path)
            .map(|(_, backend)| Arc::as_ptr(backend) as usize)
            .unwrap_or(0)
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
        self.runtime().activate(&path, opts.warmup)?;
        Ok(())
    }

    async fn transcribe(&self, req: AsrRequest) -> Result<AsrResult, BackendError> {
        if self.retired.load(Ordering::SeqCst) {
            return Err(AsrError::Inference("识别超时，请再试一次".into()).into());
        }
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
        // Clone before the long call. `abandon_stuck` replaces `self.runtime`
        // and must not drop the context this decode is still inside.
        let runtime = self.runtime();
        runtime.activate(&path, false)?;
        let transcript = LegacyAsr::transcribe(runtime.as_ref(), &audio, &legacy)?;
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
        let runtime = self.runtime();
        let live = runtime.session_held();
        runtime.unload_context();
        if !live {
            *self.path.lock().unwrap_or_else(|err| err.into_inner()) = None;
        }
        Ok(())
    }

    fn set_session_live(&self, live: bool) {
        let runtime = self.runtime();
        if live {
            runtime.hold_session();
        } else {
            runtime.release_session();
        }
    }

    fn cancel_inference(&self) {
        self.runtime().request_cancel();
    }

    fn arm_final_budget(&self, budget: std::time::Duration) {
        // Do not clear the draft's abort flag before the slot is free.
        // Metal does not poll that flag inside a GPU graph, so clearing it
        // and then waiting on the slot is the 8s release stall. `lock_timed`
        // returns immediately while the flag is set and the slot is held, and
        // clears the flag only once it owns the slot.
        self.runtime().arm_deadline(budget);
    }

    fn clear_final_budget(&self) {
        self.runtime().clear_cancel();
    }

    fn retire(&self) {
        self.retired.store(true, Ordering::SeqCst);
        let runtime = self.runtime();
        runtime.request_cancel();
        park_abandoned(runtime);
        if let Some((_, draft)) = self
            .draft
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .take()
        {
            draft.request_cancel();
            park_abandoned(draft);
        }
        smartvoice_asr::abandon_gpu_permit();
    }

    fn final_threads(&self) -> i32 {
        self.runtime().final_threads()
    }

    fn set_compute_gpu(&self, gpu: bool) {
        self.final_gpu.store(gpu, Ordering::SeqCst);
        let runtime = self.runtime();
        runtime.set_role("final");
        runtime.set_uses_gpu(gpu);
    }

    fn set_draft_gpu(&self, gpu: bool) {
        self.draft_gpu.store(gpu, Ordering::SeqCst);
        let backend = self
            .draft
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .as_ref()
            .map(|(_, backend)| Arc::clone(backend));
        if let Some(backend) = backend {
            backend.set_role("draft");
            backend.set_uses_gpu(gpu);
        }
    }

    fn abandon_stuck(&self) {
        let fresh = Arc::new(WhisperCppBackend::unconfigured());
        fresh.set_role("final");
        fresh.set_uses_gpu(self.final_gpu.load(Ordering::SeqCst));
        if let Some(path) = self.path_snapshot() {
            fresh.set_desired(&path);
        }
        let old_runtime = {
            let mut slot = self.runtime.lock().unwrap_or_else(|err| err.into_inner());
            std::mem::replace(&mut *slot, fresh)
        };
        old_runtime.request_cancel();
        let old_draft = self
            .draft
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .take();
        if let Some((_, draft)) = old_draft {
            draft.request_cancel();
            park_abandoned(draft);
        }
        // Park, do not drop. `Drop` of a context inside `whisper_full` is the
        // Metal hang. The stuck thread owns its own clone of `old_runtime`.
        park_abandoned(old_runtime);
        smartvoice_asr::abandon_gpu_permit();
        let parked = parked_backends().lock().map(|slot| slot.len()).unwrap_or(0);
        eprintln!("smartvoice: step=asr-abandon runtime=fresh draft=parked parked={parked}");
    }

    fn preload_draft(&self, path: &Path) {
        if !looks_like_whisper_model(path) {
            return;
        }
        let backend = self.resident_draft(path);
        if let Err(err) = backend.activate(path, true) {
            eprintln!("smartvoice: draft warmup skipped ({err})");
        }
    }

    fn open_stream(&self, cfg: StreamConfig) -> Result<Box<dyn AsrStream>, BackendError> {
        let Some(path) = self.path_snapshot() else {
            return Err(BackendError::unsupported("边说边出字"));
        };
        self.open_stream_at(&path, &self.model_id, cfg, true)
    }

    fn open_stream_at(
        &self,
        path: &Path,
        model_name: &str,
        cfg: StreamConfig,
        share_resident: bool,
    ) -> Result<Box<dyn AsrStream>, BackendError> {
        if !looks_like_whisper_model(path) {
            return Err(
                AsrError::Inference(format!("不是可用的 ggml 模型: {}", path.display())).into(),
            );
        }
        // Separate context from the final pass: two states on one context are
        // not safe to run together, and Metal does not poll abort inside a
        // GPU graph. The Arc is cached on `self` so dropping the stream at
        // release does not `ggml_metal_free` while the final is computing.
        let _ = share_resident;
        let backend = self.resident_draft(path);
        Ok(Box::new(RollingStream::whisper(backend, model_name, cfg)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_on;
    use crate::traits::{AsrBackend, PrepareReason};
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
        assert_eq!(caps.stream, StreamCap::Rolling);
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

    #[test]
    fn open_stream_needs_a_ggml_header() {
        let root = std::env::temp_dir().join(format!("sv-open-stream-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let path = root.join("ggml-base.bin");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&path, b"dummy-ggml").unwrap();
        let backend = WhisperInProc::new("whisper-base");
        *backend.path_cell().lock().unwrap() = Some(path.clone());
        let err = match backend.open_stream(StreamConfig::default()) {
            Err(err) => err,
            Ok(_) => panic!("dummy ggml must not open a stream"),
        };
        assert!(err.to_string().contains("ggml"), "{err}");
        assert_eq!(backend.runtime().context_loads(), 0);

        std::fs::write(&path, b"lmgg-header-only").unwrap();
        let stream = backend.open_stream(StreamConfig::default()).unwrap();
        assert!(
            backend.draft_refs(&path) >= 2,
            "the stream must hold the resident draft, refs={}",
            backend.draft_refs(&path)
        );
        let ptr = backend.draft_ptr(&path);
        drop(stream);
        assert_eq!(
            backend.draft_refs(&path),
            1,
            "dropping the stream must not free the draft context"
        );
        let again = backend.open_stream(StreamConfig::default()).unwrap();
        assert_eq!(
            backend.draft_ptr(&path),
            ptr,
            "the next press must reuse the resident draft context"
        );
        drop(again);
        assert_eq!(backend.runtime().context_loads(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn abandon_stuck_installs_a_fresh_runtime_and_keeps_the_old_one() {
        let backend = WhisperInProc::new("whisper-base");
        let before = Arc::as_ptr(&backend.runtime()) as usize;
        let parked_before = parked_backends().lock().map(|slot| slot.len()).unwrap_or(0);
        backend.abandon_stuck();
        let after = Arc::as_ptr(&backend.runtime()) as usize;
        assert_ne!(
            before, after,
            "the next session still uses the stuck runtime"
        );
        let parked = parked_backends().lock().map(|slot| slot.len()).unwrap_or(0);
        assert!(
            parked > parked_before,
            "the stuck runtime was dropped instead of parked"
        );
        let still = parked_backends()
            .lock()
            .unwrap()
            .iter()
            .any(|item| Arc::as_ptr(item) as usize == before);
        assert!(still, "the parked slot no longer holds the stuck runtime");
    }
}
