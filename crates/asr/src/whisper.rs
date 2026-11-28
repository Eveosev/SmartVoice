use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, TryLockError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
/// How long a caller waits for the other state to leave `whisper_full`.
/// The draft and the final pass share this mutex. Waiting forever is the
/// release hang: the overlay stays on “正在识别…” until the lock appears.
const SLOT_WAIT: Duration = Duration::from_secs(8);

/// Abort flag and deadline polled from whisper's ggml callback.
///
/// The callback may run on a ggml worker thread. Only atomics are touched.
struct CancelGate {
    abort: AtomicBool,
    /// Unix millis. `0` means no deadline.
    deadline_unix_ms: AtomicU64,
    deadline_fired: AtomicBool,
}

impl CancelGate {
    fn new() -> Self {
        Self {
            abort: AtomicBool::new(false),
            deadline_unix_ms: AtomicU64::new(0),
            deadline_fired: AtomicBool::new(false),
        }
    }

    fn request_cancel(&self) {
        self.abort.store(true, Ordering::SeqCst);
    }

    fn clear_cancel(&self) {
        self.abort.store(false, Ordering::SeqCst);
        self.deadline_unix_ms.store(0, Ordering::SeqCst);
        self.deadline_fired.store(false, Ordering::SeqCst);
    }

    fn arm_deadline(&self, budget: Duration) {
        let budget_ms = u64::try_from(budget.as_millis()).unwrap_or(u64::MAX).max(1);
        self.deadline_unix_ms
            .store(unix_ms().saturating_add(budget_ms), Ordering::SeqCst);
        self.deadline_fired.store(false, Ordering::SeqCst);
    }

    fn abort_requested(&self) -> bool {
        self.abort.load(Ordering::SeqCst)
    }

    fn should_abort(&self) -> bool {
        if self.abort.load(Ordering::SeqCst) {
            return true;
        }
        let deadline = self.deadline_unix_ms.load(Ordering::SeqCst);
        if deadline == 0 {
            return false;
        }
        if unix_ms() >= deadline {
            self.deadline_fired.store(true, Ordering::SeqCst);
            return true;
        }
        false
    }

    fn take_deadline_fired(&self) -> bool {
        self.deadline_fired.swap(false, Ordering::SeqCst)
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// # Safety
/// `data` is null or points at a live [`CancelGate`]. whisper.cpp calls this
/// from the thread inside `whisper_full`, which does not outlive the backend
/// borrow that installed the pointer.
unsafe extern "C" fn abort_from_gate(data: *mut c_void) -> bool {
    if data.is_null() {
        return false;
    }
    let gate = unsafe { &*(data.cast::<CancelGate>()) };
    gate.should_abort()
}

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
    final_state: Option<WhisperState>,
    /// Second state on the same context. Rolling draft decode uses this one.
    draft_state: Option<WhisperState>,
    draft_threads: i32,
    uses_gpu: bool,
    role: &'static str,
}

/// One Metal device is shared by every whisper context in the process.
/// `whisper_full` and `whisper_free` both touch it. Overlapping those is the
/// hang: the final's graph never returns, so the abort flag is never polled.
///
/// The holder is a generation, not a `Mutex`: a stuck graph cannot be unlocked
/// from the watchdog thread. [`abandon_gpu_permit`] clears the holder so the
/// next pass does not wait. The stuck thread keeps running; its guard's `Drop`
/// only clears the holder when the generation still matches.
static GPU_HOLDER: AtomicU64 = AtomicU64::new(0);
static GPU_NEXT: AtomicU64 = AtomicU64::new(1);
static PERMIT_WAIT_MS: AtomicU64 = AtomicU64::new(0);
static DRAFT_COMPUTE_MS: AtomicU64 = AtomicU64::new(0);
static FINAL_COMPUTE_MS: AtomicU64 = AtomicU64::new(0);

/// Where one session's whisper time went. Reset at `begin_dictation`.
#[derive(Debug, Clone, Copy, Default)]
pub struct DecodeTiming {
    pub permit_wait_ms: u64,
    pub draft_ms: u64,
    pub final_ms: u64,
}

pub fn reset_decode_timing() {
    PERMIT_WAIT_MS.store(0, Ordering::Relaxed);
    DRAFT_COMPUTE_MS.store(0, Ordering::Relaxed);
    FINAL_COMPUTE_MS.store(0, Ordering::Relaxed);
}

pub fn decode_timing() -> DecodeTiming {
    DecodeTiming {
        permit_wait_ms: PERMIT_WAIT_MS.load(Ordering::Relaxed),
        draft_ms: DRAFT_COMPUTE_MS.load(Ordering::Relaxed),
        final_ms: FINAL_COMPUTE_MS.load(Ordering::Relaxed),
    }
}

fn note_permit_wait(wait_ms: u64) {
    PERMIT_WAIT_MS.fetch_add(wait_ms, Ordering::Relaxed);
}

fn note_compute(role: &str, elapsed_ms: u64) {
    let cell = if role == "draft" {
        &DRAFT_COMPUTE_MS
    } else {
        &FINAL_COMPUTE_MS
    };
    cell.fetch_add(elapsed_ms, Ordering::Relaxed);
}

#[derive(Debug)]
struct GpuGuard {
    generation: u64,
    role: &'static str,
    acquired: Instant,
}

impl Drop for GpuGuard {
    fn drop(&mut self) {
        let released = GPU_HOLDER
            .compare_exchange(self.generation, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok();
        let held_ms = u64::try_from(self.acquired.elapsed().as_millis()).unwrap_or(u64::MAX);
        gpu_trace(&format!(
            "step=gpu-release ctx={} held_ms={held_ms} owner={}",
            self.role,
            u8::from(released)
        ));
    }
}

fn next_gpu_generation() -> u64 {
    loop {
        let generation = GPU_NEXT.fetch_add(1, Ordering::SeqCst);
        if generation != 0 {
            return generation;
        }
    }
}

fn gpu_permit(role: &'static str) -> GpuGuard {
    match acquire_gpu(role, None) {
        Ok(guard) => guard,
        Err(_) => unreachable!("blocking gpu permit has no deadline"),
    }
}

/// Wait for [`gpu_permit`], but return `识别超时` when the caller's deadline
/// (or cancel flag) trips first. Metal does not poll the abort callback inside
/// a command buffer; this wait is the part that can still return.
fn gpu_permit_for(role: &'static str, gate: &CancelGate) -> Result<GpuGuard, AsrError> {
    acquire_gpu(role, Some(gate))
}

/// CPU contexts do not take the permit. A CPU final must not sit behind a
/// Metal graph, and a GPU final must not sit behind CPU work.
fn take_gpu(
    uses_gpu: bool,
    role: &'static str,
    gate: Option<&CancelGate>,
) -> Result<Option<GpuGuard>, AsrError> {
    if !uses_gpu {
        return Ok(None);
    }
    match gate {
        Some(gate) => Ok(Some(gpu_permit_for(role, gate)?)),
        None => Ok(Some(gpu_permit(role))),
    }
}

fn acquire_gpu(role: &'static str, gate: Option<&CancelGate>) -> Result<GpuGuard, AsrError> {
    let started = Instant::now();
    let mut logged_wait = false;
    let generation = next_gpu_generation();
    loop {
        match GPU_HOLDER.compare_exchange(0, generation, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => {
                let wait_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                note_permit_wait(wait_ms);
                gpu_trace(&format!(
                    "step=gpu-acquired ctx={role} wait_ms={wait_ms} gen={generation}"
                ));
                return Ok(GpuGuard {
                    generation,
                    role,
                    acquired: Instant::now(),
                });
            }
            Err(holder) => {
                if !logged_wait {
                    logged_wait = true;
                    gpu_trace(&format!("step=gpu-wait ctx={role} holder={holder}"));
                }
                if let Some(gate) = gate {
                    if gate.should_abort() || started.elapsed() >= Duration::from_secs(20) {
                        let wait_ms =
                            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                        note_permit_wait(wait_ms);
                        return Err(AsrError::Inference("识别超时".into()));
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

/// Let the next pass take the GPU even if a Metal graph never returns.
/// The stuck call keeps running. Its guard will not clear a newer holder.
pub fn abandon_gpu_permit() {
    let holder = GPU_HOLDER.swap(0, Ordering::SeqCst);
    eprintln!(
        "smartvoice: t={} step=gpu-abandon holder={holder}",
        unix_ms()
    );
}

fn gpu_trace(msg: &str) {
    if !gpu_log_enabled() {
        return;
    }
    eprintln!("smartvoice: t={} {msg}", unix_ms());
}

fn gpu_log_enabled() -> bool {
    if std::env::var("SMARTVOICE_STREAM_LOG").ok().as_deref() == Some("1") {
        return true;
    }
    std::env::var("RUST_LOG").ok().is_some_and(|raw| {
        raw.split(',').any(|part| {
            let level = part
                .rsplit_once('=')
                .map(|(_, level)| level)
                .unwrap_or(part)
                .trim();
            level.eq_ignore_ascii_case("debug") || level.eq_ignore_ascii_case("trace")
        })
    })
}

impl Drop for States {
    fn drop(&mut self) {
        // Take the states while the permit is held. A Drop that locks after
        // the guard goes out of scope frees the Metal context while another
        // context may still be inside `whisper_full`. CPU contexts skip this:
        // they never touched the Metal device.
        let _gpu = if self.uses_gpu {
            Some(gpu_permit(self.role))
        } else {
            None
        };
        drop(self.final_state.take());
        drop(self.draft_state.take());
    }
}

struct Slot {
    desired: Option<PathBuf>,
    lease: ContextLease,
    states: Option<States>,
    warmed: bool,
    pending_unload: bool,
    last_reused: bool,
    /// Default true so a backend that never heard a device choice still
    /// serializes on the permit. The engine sets this from the catalog before load.
    uses_gpu: bool,
    role: &'static str,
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
            uses_gpu: true,
            role: "final",
        }
    }
}

/// whisper.cpp backend. The ggml context is created once per path and reused.
///
/// `final_state` and `draft_state` share `inner`. A decode holds that mutex for
/// the whole `whisper_full`, so the other pass must not wait on it forever.
pub struct WhisperCppBackend {
    inner: Mutex<Slot>,
    gate: CancelGate,
    /// Mirrors [`Slot::uses_gpu`] so an unchanged choice does not wait on `whisper_full`.
    uses_gpu: AtomicBool,
    /// `true` is the draft context. An unchanged role does not take the slot lock.
    role_draft: AtomicBool,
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
            gate: CancelGate::new(),
            uses_gpu: AtomicBool::new(true),
            role_draft: AtomicBool::new(false),
        }
    }

    /// Ask the in-flight `whisper_full` to return. Does not take the slot lock.
    pub fn request_cancel(&self) {
        self.gate.request_cancel();
    }

    /// Drop a previous release's abort so the next final pass can run.
    pub fn clear_cancel(&self) {
        self.gate.clear_cancel();
    }

    /// `whisper_full` returns `识别超时` once this budget elapses.
    pub fn arm_deadline(&self, budget: Duration) {
        self.gate.arm_deadline(budget);
    }

    pub fn final_threads(&self) -> i32 {
        thread_count(FINAL_THREAD_CAP)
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

    /// `false` means this context stays on CPU and does not take the GPU permit.
    /// A change drops a loaded context so the next activate follows the new device.
    pub fn set_uses_gpu(&self, gpu: bool) {
        if self.uses_gpu.swap(gpu, Ordering::SeqCst) == gpu {
            return;
        }
        let mut slot = self.lock();
        // Drop while the old flag is still on the states. CPU drops skip the permit.
        slot.states = None;
        slot.lease.loaded = None;
        slot.warmed = false;
        slot.uses_gpu = gpu;
    }

    pub fn set_role(&self, role: &'static str) {
        let draft = role == "draft";
        if self.role_draft.swap(draft, Ordering::SeqCst) == draft {
            return;
        }
        self.lock().role = if draft { "draft" } else { "final" };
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
        let gate = std::ptr::from_ref(&self.gate);
        let mut slot = self.lock_timed()?;
        let Some(desired) = slot.desired.clone() else {
            return Err(AsrError::NotConfigured);
        };
        match slot.lease.request(&desired) {
            LeaseOp::Reuse => {
                slot.last_reused = true;
                if warmup && !slot.warmed {
                    warm_final(&mut slot, gate)?;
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
                let uses_gpu = slot.uses_gpu;
                let role = slot.role;
                let states = load_states(&path, uses_gpu, role)?;
                slot.states = Some(states);
                slot.lease.commit_load(path);
                slot.warmed = false;
                slot.last_reused = false;
                if warmup {
                    warm_final(&mut slot, gate)?;
                }
                Ok(())
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.inner.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// Same mutex as [`Self::lock`], but it gives up instead of waiting out a
    /// draft that is stuck inside `whisper_full`.
    fn lock_timed(&self) -> Result<std::sync::MutexGuard<'_, Slot>, AsrError> {
        let started = Instant::now();
        loop {
            match self.inner.try_lock() {
                Ok(guard) => {
                    // The draft's cancel must not abort the pass that now owns
                    // the slot. The deadline stays so this pass can still time out.
                    self.gate.abort.store(false, Ordering::SeqCst);
                    return Ok(guard);
                }
                Err(TryLockError::Poisoned(err)) => {
                    self.gate.abort.store(false, Ordering::SeqCst);
                    return Ok(err.into_inner());
                }
                Err(TryLockError::WouldBlock) => {
                    // Metal leaves this mutex held until the GPU graph returns.
                    // A set abort flag means the owner was already asked to
                    // stop; waiting out the budget is the stall.
                    //
                    // With a deadline armed (the final's 20s budget) that
                    // deadline is the wait. SLOT_WAIT is only the cap when
                    // nobody armed a deadline, so a cold warmup cannot turn a
                    // real final into an 8s timeout, and a caller that did
                    // not arm one still cannot sit forever.
                    if self.gate.abort_requested() || self.slot_wait_elapsed(started) {
                        return Err(AsrError::Inference("识别超时".into()));
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    fn slot_wait_elapsed(&self, started: Instant) -> bool {
        let deadline = self.gate.deadline_unix_ms.load(Ordering::SeqCst);
        if deadline == 0 {
            return started.elapsed() >= SLOT_WAIT;
        }
        unix_ms() >= deadline
    }
}

#[cfg(target_os = "macos")]
fn metal_device_available() -> bool {
    use std::ffi::c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {}
    #[link(name = "Metal", kind = "framework")]
    extern "C" {
        fn MTLCreateSystemDefaultDevice() -> *mut c_void;
    }
    #[link(name = "objc")]
    extern "C" {
        fn objc_release(object: *mut c_void);
    }

    // The Create function returns a retained device or nil in a session without Metal.
    unsafe {
        let device = MTLCreateSystemDefaultDevice();
        if device.is_null() {
            return false;
        }
        objc_release(device);
        true
    }
}

fn load_states(path: &Path, uses_gpu: bool, role: &'static str) -> Result<States, AsrError> {
    #[cfg(target_os = "macos")]
    let uses_gpu = if uses_gpu && !metal_device_available() {
        eprintln!("smartvoice: no accessible Metal device; using CPU for {role}");
        false
    } else {
        uses_gpu
    };
    let device = if uses_gpu { "gpu" } else { "cpu" };
    eprintln!(
        "smartvoice: model load path={} ctx={role} device={device}",
        path.display()
    );
    let _gpu = take_gpu(uses_gpu, role, None)?;
    let path_str = path
        .to_str()
        .ok_or_else(|| AsrError::Inference("model path is not utf-8".into()))?;
    let mut params = WhisperContextParameters::default();
    params.use_gpu(uses_gpu);
    let ctx = WhisperContext::new_with_params(path_str, params)
        .map_err(|err| AsrError::Inference(err.to_string()))?;
    let final_state = ctx
        .create_state()
        .map_err(|err| AsrError::Inference(err.to_string()))?;
    let draft_state = ctx
        .create_state()
        .map_err(|err| AsrError::Inference(err.to_string()))?;
    Ok(States {
        final_state: Some(final_state),
        draft_state: Some(draft_state),
        draft_threads: thread_count(DRAFT_THREAD_CAP),
        uses_gpu,
        role,
    })
}

fn warm_final(slot: &mut Slot, gate: *const CancelGate) -> Result<(), AsrError> {
    let states = slot.states.as_mut().ok_or(AsrError::NotConfigured)?;
    let uses_gpu = states.uses_gpu;
    let role = states.role;
    let state = states.final_state.as_mut().ok_or(AsrError::NotConfigured)?;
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
    decode(
        state,
        &silence,
        &req,
        FINAL_THREAD_CAP,
        gate,
        uses_gpu,
        role,
    )?;
    slot.warmed = true;
    Ok(())
}

fn decode(
    state: &mut WhisperState,
    audio: &AudioChunk,
    req: &AsrRequest,
    thread_cap: usize,
    gate: *const CancelGate,
    uses_gpu: bool,
    role: &'static str,
) -> Result<Transcript, AsrError> {
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    params.set_translate(false);
    let threads = thread_count(thread_cap);
    params.set_n_threads(threads);
    // The default ladder reruns the utterance at 0.0, 0.2, 0.4, … when the
    // logprob check fails. That is a second (and third) full decode, not beam
    // search, and it is what makes one release look stuck.
    params.set_temperature(0.0);
    params.set_temperature_inc(0.0);
    if role == "draft" {
        params.set_no_context(true);
        params.set_single_segment(true);
        params.set_no_timestamps(true);
    }
    let lang = match req.language_hint.as_deref() {
        Some(lang) if !lang.is_empty() && lang != "auto" => lang.to_string(),
        _ => "auto".to_string(),
    };
    params.set_language(Some(&lang));
    let prompt = compose_whisper_prompt(req);
    if !prompt.is_empty() {
        params.set_initial_prompt(&prompt);
    }
    // The pointer stays valid for this `full`: `gate` lives on the backend
    // the caller is borrowing. `set_abort_callback_safe` stores a different
    // pointer than its trampoline reads, so it is not used.
    unsafe {
        params.set_abort_callback(Some(abort_from_gate));
        params.set_abort_callback_user_data(gate.cast_mut().cast());
    }
    let mut float = vec![0.0f32; audio.pcm.len()];
    whisper_rs::convert_integer_to_float_audio(&audio.pcm, &mut float)
        .map_err(|err| AsrError::Inference(err.to_string()))?;
    let gate_ref = unsafe { &*gate };
    let _gpu = take_gpu(uses_gpu, role, Some(gate_ref))?;
    let samples = float.len();
    let device = if uses_gpu { "gpu" } else { "cpu" };
    gpu_trace(&format!(
        "step=whisper-full-start ctx={role} device={device} samples={samples}"
    ));
    let full_started = Instant::now();
    let full_result = state.full(params, &float);
    let full_ms = u64::try_from(full_started.elapsed().as_millis()).unwrap_or(u64::MAX);
    note_compute(role, full_ms);
    gpu_trace(&format!(
        "step=whisper-full-end ctx={role} device={device} elapsed_ms={full_ms}"
    ));
    drop(_gpu);
    // The callback is not polled inside a Metal command buffer. When the
    // graph does return, the clock is the deadline even if the flag was never set.
    let deadline = gate_ref.deadline_unix_ms.load(Ordering::SeqCst);
    let past_deadline = deadline != 0 && unix_ms() >= deadline;
    let timed_out = gate_ref.take_deadline_fired() || past_deadline;
    let aborted = gate_ref.abort_requested();
    if timed_out || aborted {
        return Err(AsrError::Inference("识别超时".into()));
    }
    full_result.map_err(|err| AsrError::Inference(err.to_string()))?;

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
        self.ensure(false)?;
        if audio.pcm.is_empty() {
            return Ok(Transcript::default());
        }
        let gate = std::ptr::from_ref(&self.gate);
        let mut slot = self.lock_timed()?;
        let states = slot.states.as_mut().ok_or(AsrError::NotConfigured)?;
        let uses_gpu = states.uses_gpu;
        let role = states.role;
        let state = states.final_state.as_mut().ok_or(AsrError::NotConfigured)?;
        decode(state, audio, req, FINAL_THREAD_CAP, gate, uses_gpu, role)
    }
}

impl WhisperCppBackend {
    /// Draft pass on the resident context's second state. Does not touch `final_state`.
    pub fn transcribe_draft(
        &self,
        audio: &AudioChunk,
        req: &AsrRequest,
    ) -> Result<Transcript, AsrError> {
        self.ensure(false)?;
        if audio.pcm.is_empty() {
            return Ok(Transcript::default());
        }
        let gate = std::ptr::from_ref(&self.gate);
        let mut slot = self.lock_timed()?;
        let states = slot.states.as_mut().ok_or(AsrError::NotConfigured)?;
        let uses_gpu = states.uses_gpu;
        let role = states.role;
        let state = states.draft_state.as_mut().ok_or(AsrError::NotConfigured)?;
        decode(state, audio, req, DRAFT_THREAD_CAP, gate, uses_gpu, role)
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
    fn lock_timed_does_not_sit_out_slot_wait_when_cancel_is_set() {
        let backend = std::sync::Arc::new(WhisperCppBackend::unconfigured());
        let _hold = backend.inner.lock().unwrap_or_else(|err| err.into_inner());
        backend.request_cancel();
        let worker = std::sync::Arc::clone(&backend);
        let started = Instant::now();
        let result = std::thread::spawn(move || {
            worker
                .lock_timed()
                .map(|_| ())
                .map_err(|err| err.to_string())
        })
        .join()
        .expect("lock thread");
        let elapsed = started.elapsed();
        assert!(result.is_err(), "{result:?}");
        assert!(
            elapsed < Duration::from_millis(200),
            "cancel should not wait out SLOT_WAIT, elapsed={elapsed:?}"
        );
    }

    #[test]
    fn lock_timed_waits_out_the_armed_deadline_not_slot_wait() {
        let backend = std::sync::Arc::new(WhisperCppBackend::unconfigured());
        let _hold = backend.inner.lock().unwrap_or_else(|err| err.into_inner());
        backend.arm_deadline(Duration::from_millis(80));
        let worker = std::sync::Arc::clone(&backend);
        let started = Instant::now();
        let result = std::thread::spawn(move || {
            worker
                .lock_timed()
                .map(|_| ())
                .map_err(|err| err.to_string())
        })
        .join()
        .expect("lock thread");
        let elapsed = started.elapsed();
        assert!(result.is_err(), "{result:?}");
        assert!(
            elapsed < Duration::from_millis(500),
            "armed deadline should not wait out SLOT_WAIT, elapsed={elapsed:?}"
        );
        assert!(
            elapsed >= Duration::from_millis(50),
            "returned before the armed deadline, elapsed={elapsed:?}"
        );
    }

    #[test]
    fn acquiring_the_slot_clears_a_stale_abort_and_keeps_the_deadline() {
        let backend = WhisperCppBackend::unconfigured();
        backend.arm_deadline(Duration::from_secs(20));
        backend.request_cancel();
        let guard = backend.lock_timed().expect("free slot");
        assert!(!backend.gate.abort.load(Ordering::SeqCst));
        assert_ne!(backend.gate.deadline_unix_ms.load(Ordering::SeqCst), 0);
        drop(guard);
    }

    #[test]
    fn cancel_gate_trips_on_request_and_on_a_passed_deadline() {
        let gate = CancelGate::new();
        assert!(!gate.should_abort());
        gate.arm_deadline(Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(5));
        assert!(gate.should_abort());
        assert!(gate.take_deadline_fired());
        gate.clear_cancel();
        assert!(!gate.should_abort());
        gate.request_cancel();
        assert!(gate.should_abort());
        assert!(!gate.take_deadline_fired());
        gate.clear_cancel();
        assert!(!gate.abort_requested());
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

    fn serialize_gpu_tests() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|err| err.into_inner())
    }

    #[test]
    fn gpu_permit_is_exclusive_across_contexts() {
        let _serial = serialize_gpu_tests();
        let entered = std::sync::Arc::new(AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&entered);
        let _hold = gpu_permit("final");
        let worker = std::thread::spawn(move || {
            let _permit = gpu_permit("draft");
            flag.store(true, Ordering::SeqCst);
        });
        std::thread::sleep(Duration::from_millis(80));
        assert!(
            !entered.load(Ordering::SeqCst),
            "a second context took the gpu permit while the first still held it"
        );
        drop(_hold);
        worker.join().expect("gpu waiter");
        assert!(entered.load(Ordering::SeqCst));
    }

    #[test]
    fn waiting_for_the_gpu_permit_honors_the_deadline() {
        let _serial = serialize_gpu_tests();
        let backend = WhisperCppBackend::unconfigured();
        // Arm after this thread owns the permit. Arming first would let a
        // neighbour test's 80 ms hold burn the budget before we start waiting.
        let _hold = gpu_permit("final");
        backend.arm_deadline(Duration::from_millis(50));
        let started = Instant::now();
        let err = gpu_permit_for("draft", &backend.gate).expect_err("deadline");
        let elapsed = started.elapsed();
        assert!(
            err.to_string().contains("识别超时"),
            "deadline should surface as 识别超时, got {err}"
        );
        assert!(
            elapsed < Duration::from_millis(400),
            "gpu wait ignored the deadline, elapsed={elapsed:?}"
        );
        assert!(
            elapsed >= Duration::from_millis(40),
            "returned before the deadline, elapsed={elapsed:?}"
        );
    }

    #[test]
    fn abandoning_the_gpu_permit_unblocks_the_next_acquire() {
        let _serial = serialize_gpu_tests();
        let hold = gpu_permit("final");
        let entered = std::sync::Arc::new(AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&entered);
        let worker = std::thread::spawn(move || {
            let permit = gpu_permit("final");
            flag.store(true, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(40));
            permit
        });
        std::thread::sleep(Duration::from_millis(30));
        assert!(
            !entered.load(Ordering::SeqCst),
            "the next acquire ran while the first guard still owned the gpu"
        );
        let started = Instant::now();
        abandon_gpu_permit();
        let next = worker.join().expect("gpu waiter");
        assert!(
            entered.load(Ordering::SeqCst),
            "abandon did not let the next acquire in"
        );
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "the next acquire waited on the stuck holder, elapsed={:?}",
            started.elapsed()
        );
        let blocked = std::sync::Arc::new(AtomicBool::new(false));
        let blocked_flag = std::sync::Arc::clone(&blocked);
        let waiter = std::thread::spawn(move || {
            let _permit = gpu_permit("final");
            blocked_flag.store(true, Ordering::SeqCst);
        });
        std::thread::sleep(Duration::from_millis(40));
        drop(hold);
        assert!(
            !blocked.load(Ordering::SeqCst),
            "the abandoned guard's drop cleared the newer holder"
        );
        drop(next);
        waiter.join().expect("third acquire");
        assert!(blocked.load(Ordering::SeqCst));
    }

    #[test]
    fn a_cpu_context_does_not_take_the_gpu_permit() {
        let _serial = serialize_gpu_tests();
        let _hold = gpu_permit("final");
        let started = Instant::now();
        let guard = take_gpu(false, "final", None).expect("cpu skip");
        assert!(guard.is_none());
        assert!(
            started.elapsed() < Duration::from_millis(50),
            "cpu context waited on the gpu permit, elapsed={:?}",
            started.elapsed()
        );
    }
}
