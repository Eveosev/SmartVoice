use std::path::{Path, PathBuf};
use std::sync::Mutex;

use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
};

use crate::{
    compose_whisper_prompt, AsrBackend, AsrBackendKind, AsrError, AsrRequest, Transcript,
    TranscriptSegment,
};
use smartvoice_audio::AudioChunk;

/// ggml (`lmgg`) and gguf (`GGUF`) headers. Anything else is not loaded.
pub fn looks_like_whisper_model(path: &Path) -> bool {
    let mut buf = [0u8; 4];
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    if std::io::Read::read(&mut file, &mut buf).ok() != Some(4) {
        return false;
    }
    matches!(u32::from_le_bytes(buf), 0x6767_6d6c | 0x4655_4747)
}

/// Half a second of 16 kHz silence. Long enough for the first kernel compile.
pub const WARMUP_SAMPLES: usize = 8_000;

const FINAL_THREAD_CAP: usize = 8;
const DRAFT_THREAD_CAP: usize = 4;

pub fn capped_threads(parallelism: usize, cap: usize) -> i32 {
    let n = parallelism.max(1);
    n.clamp(1, cap.max(1)) as i32
}

fn thread_count(cap: usize) -> i32 {
    let n = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    capped_threads(n, cap)
}

/// Decides when a resident context may be built again.
///
/// The same path is reused. A different path during a session is remembered
/// and loaded only after the session ends. The first load is allowed during
/// a session, because that is the model the press already froze.
#[derive(Debug, Default)]
struct ContextLease {
    loaded: Option<PathBuf>,
    pending: Option<PathBuf>,
    session: bool,
    loads: u64,
}

enum LeaseOp {
    Reuse,
    Load(PathBuf),
    Deferred,
}

impl ContextLease {
    fn request(&mut self, path: &Path) -> LeaseOp {
        if self.loaded.as_deref() == Some(path) {
            self.pending = None;
            return LeaseOp::Reuse;
        }
        if self.session && self.loaded.is_some() {
            self.pending = Some(path.to_path_buf());
            return LeaseOp::Deferred;
        }
        self.pending = None;
        LeaseOp::Load(path.to_path_buf())
    }

    fn commit_load(&mut self, path: PathBuf) {
        self.loaded = Some(path);
        self.pending = None;
        self.loads += 1;
    }
}

struct States {
    final_state: WhisperState,
    /// Second state on the same context. Rolling draft decode uses this one.
    draft_state: WhisperState,
    draft_threads: i32,
}

struct Slot {
    desired: Option<PathBuf>,
    lease: ContextLease,
    states: Option<States>,
    warmed: bool,
    pending_unload: bool,
    last_reused: bool,
}

impl Slot {
    fn empty() -> Self {
        Self {
            desired: None,
            lease: ContextLease::default(),
            states: None,
            warmed: false,
            pending_unload: false,
            last_reused: false,
        }
    }
}

/// whisper.cpp backend. The ggml context is created once per path and reused.
pub struct WhisperCppBackend {
    inner: Mutex<Slot>,
}

impl Default for WhisperCppBackend {
    fn default() -> Self {
        Self::unconfigured()
    }
}

impl WhisperCppBackend {
    pub fn unconfigured() -> Self {
        Self {
            inner: Mutex::new(Slot::empty()),
        }
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self, AsrError> {
        let path = path.as_ref();
        if !path.exists() {
            return Err(AsrError::ModelMissing(path.display().to_string()));
        }
        let backend = Self::unconfigured();
        backend.set_desired(path);
        Ok(backend)
    }

    pub fn context_loads(&self) -> u64 {
        self.lock().lease.loads
    }

    pub fn warmed(&self) -> bool {
        self.lock().warmed
    }

    pub fn resident_states(&self) -> usize {
        if self.lock().states.is_some() {
            2
        } else {
            0
        }
    }

    pub fn draft_threads(&self) -> i32 {
        self.lock()
            .states
            .as_ref()
            .map(|states| states.draft_threads)
            .unwrap_or(0)
    }

    pub fn loaded_path(&self) -> Option<PathBuf> {
        self.lock().lease.loaded.clone()
    }

    pub fn last_reused_context(&self) -> bool {
        self.lock().last_reused
    }

    pub fn hold_session(&self) {
        self.lock().lease.session = true;
    }

    pub fn release_session(&self) {
        let mut slot = self.lock();
        slot.lease.session = false;
        if slot.pending_unload && slot.lease.pending.is_none() {
            slot.pending_unload = false;
            slot.states = None;
            slot.lease.loaded = None;
            slot.warmed = false;
        }
    }

    pub fn session_held(&self) -> bool {
        self.lock().lease.session
    }

    pub fn set_desired(&self, path: &Path) {
        self.lock().desired = Some(path.to_path_buf());
    }

    /// Load the desired model. `warmup` also runs the silent inference.
    pub fn activate(&self, path: &Path, warmup: bool) -> Result<(), AsrError> {
        self.set_desired(path);
        self.ensure(warmup)
    }

    pub fn warmup(&self) -> Result<(), AsrError> {
        self.ensure(true)
    }

    pub fn unload_context(&self) {
        let mut slot = self.lock();
        if slot.lease.session && slot.states.is_some() {
            slot.pending_unload = true;
            return;
        }
        slot.states = None;
        slot.lease.loaded = None;
        slot.warmed = false;
        slot.pending_unload = false;
    }

    fn ensure(&self, warmup: bool) -> Result<(), AsrError> {
        let mut slot = self.lock();
        let Some(desired) = slot.desired.clone() else {
            return Err(AsrError::NotConfigured);
        };
        match slot.lease.request(&desired) {
            LeaseOp::Reuse => {
                slot.last_reused = true;
                if warmup && !slot.warmed {
                    warm_final(&mut slot)?;
                }
                Ok(())
            }
            LeaseOp::Deferred => {
                slot.last_reused = true;
                Ok(())
            }
            LeaseOp::Load(path) => {
                if !looks_like_whisper_model(&path) {
                    return Err(AsrError::Inference(format!(
                        "不是可用的 ggml 模型: {}",
                        path.display()
                    )));
                }
                let states = load_states(&path)?;
                slot.states = Some(states);
                slot.lease.commit_load(path);
                slot.warmed = false;
                slot.last_reused = false;
                if warmup {
                    warm_final(&mut slot)?;
                }
                Ok(())
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.inner.lock().unwrap_or_else(|err| err.into_inner())
    }
}

fn load_states(path: &Path) -> Result<States, AsrError> {
    let path_str = path
        .to_str()
        .ok_or_else(|| AsrError::Inference("model path is not utf-8".into()))?;
    let ctx = WhisperContext::new_with_params(path_str, WhisperContextParameters::default())
        .map_err(|err| AsrError::Inference(err.to_string()))?;
    let final_state = ctx
        .create_state()
        .map_err(|err| AsrError::Inference(err.to_string()))?;
    let draft_state = ctx
        .create_state()
        .map_err(|err| AsrError::Inference(err.to_string()))?;
    Ok(States {
        final_state,
        draft_state,
        draft_threads: thread_count(DRAFT_THREAD_CAP),
    })
}

fn warm_final(slot: &mut Slot) -> Result<(), AsrError> {
    let states = slot.states.as_mut().ok_or(AsrError::NotConfigured)?;
    let silence = AudioChunk {
        sample_rate_hz: 16_000,
        channels: 1,
        pcm: vec![0; WARMUP_SAMPLES],
    };
    let req = AsrRequest {
        language_hint: Some("zh".into()),
        hotwords: Vec::new(),
        initial_prompt: None,
    };
    decode(&mut states.final_state, &silence, &req, FINAL_THREAD_CAP)?;
    slot.warmed = true;
    Ok(())
}

fn decode(
    state: &mut WhisperState,
    audio: &AudioChunk,
    req: &AsrRequest,
    thread_cap: usize,
) -> Result<Transcript, AsrError> {
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    params.set_translate(false);
    params.set_n_threads(thread_count(thread_cap));
    let lang = match req.language_hint.as_deref() {
        Some(lang) if !lang.is_empty() && lang != "auto" => lang.to_string(),
        _ => "auto".to_string(),
    };
    params.set_language(Some(&lang));
    let prompt = compose_whisper_prompt(req);
    if !prompt.is_empty() {
        params.set_initial_prompt(&prompt);
    }
    let mut float = vec![0.0f32; audio.pcm.len()];
    whisper_rs::convert_integer_to_float_audio(&audio.pcm, &mut float)
        .map_err(|err| AsrError::Inference(err.to_string()))?;
    state
        .full(params, &float)
        .map_err(|err| AsrError::Inference(err.to_string()))?;

    let mut segments = Vec::new();
    let mut text = String::new();
    for segment in state.as_iter() {
        let piece = segment.to_string();
        let trimmed = piece.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(trimmed);
        let start_ms = (segment.start_timestamp() as u64).saturating_mul(10);
        let end_ms = (segment.end_timestamp() as u64).saturating_mul(10);
        segments.push(TranscriptSegment {
            text: trimmed.to_string(),
            stable: true,
            start_ms,
            end_ms,
        });
    }
    Ok(Transcript {
        text,
        detected_language: req.language_hint.clone(),
        segments,
    })
}

impl AsrBackend for WhisperCppBackend {
    fn kind(&self) -> AsrBackendKind {
        AsrBackendKind::WhisperCpp
    }

    fn transcribe(&self, audio: &AudioChunk, req: &AsrRequest) -> Result<Transcript, AsrError> {
        if self.lock().desired.is_none() {
            return Err(AsrError::NotConfigured);
        }
        if audio.pcm.is_empty() {
            return Ok(Transcript::default());
        }
        self.ensure(false)?;
        let mut slot = self.lock();
        let states = slot.states.as_mut().ok_or(AsrError::NotConfigured)?;
        decode(&mut states.final_state, audio, req, FINAL_THREAD_CAP)
    }
}

impl WhisperCppBackend {
    /// Draft pass on the resident context's second state. Does not touch `final_state`.
    pub fn transcribe_draft(
        &self,
        audio: &AudioChunk,
        req: &AsrRequest,
    ) -> Result<Transcript, AsrError> {
        if self.lock().desired.is_none() {
            return Err(AsrError::NotConfigured);
        }
        if audio.pcm.is_empty() {
            return Ok(Transcript::default());
        }
        self.ensure(false)?;
        let mut slot = self.lock();
        let states = slot.states.as_mut().ok_or(AsrError::NotConfigured)?;
        decode(&mut states.draft_state, audio, req, DRAFT_THREAD_CAP)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lease_reuses_then_defers_a_new_path_until_the_session_ends() {
        let mut lease = ContextLease::default();
        let first = Path::new("/models/whisper-base/ggml-base.bin");
        let second = Path::new("/models/whisper-tiny/ggml-tiny.bin");
        assert!(matches!(lease.request(first), LeaseOp::Load(_)));
        lease.commit_load(first.to_path_buf());
        assert_eq!(lease.loads, 1);
        assert!(matches!(lease.request(first), LeaseOp::Reuse));
        assert_eq!(lease.loads, 1);

        lease.session = true;
        assert!(matches!(lease.request(second), LeaseOp::Deferred));
        assert_eq!(lease.loads, 1);
        assert_eq!(lease.loaded.as_deref(), Some(first));
        assert_eq!(lease.pending.as_deref(), Some(second));

        lease.session = false;
        assert!(matches!(lease.request(second), LeaseOp::Load(_)));
        lease.commit_load(second.to_path_buf());
        assert_eq!(lease.loads, 2);
        assert!(lease.pending.is_none());
    }

    #[test]
    fn first_load_is_allowed_while_a_session_is_already_open() {
        let mut lease = ContextLease {
            session: true,
            ..ContextLease::default()
        };
        let path = Path::new("/models/whisper-base/ggml-base.bin");
        assert!(matches!(lease.request(path), LeaseOp::Load(_)));
    }

    #[test]
    fn thread_caps_follow_the_final_and_draft_budgets() {
        assert_eq!(capped_threads(16, FINAL_THREAD_CAP), 8);
        assert_eq!(capped_threads(16, DRAFT_THREAD_CAP), 4);
        assert_eq!(capped_threads(2, FINAL_THREAD_CAP), 2);
        assert_eq!(capped_threads(0, DRAFT_THREAD_CAP), 1);
    }

    #[test]
    fn garbage_file_does_not_become_a_resident_context() {
        let path = std::env::temp_dir().join(format!(
            "smartvoice-not-ggml-{}-{}.bin",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, b"not-a-real-model").unwrap();
        let asr = WhisperCppBackend::open(&path).unwrap();
        let err = asr.warmup().unwrap_err();
        assert!(matches!(err, AsrError::Inference(_)));
        assert_eq!(asr.context_loads(), 0);
        assert_eq!(asr.resident_states(), 0);
        assert!(!asr.warmed());
        let _ = std::fs::remove_file(&path);
    }
}
