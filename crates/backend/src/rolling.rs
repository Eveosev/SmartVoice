//! Rolling whisper draft decoder.
//!
//! Capture never calls into whisper. `push_pcm` only appends samples and, when
//! the hop is due, leaves the newest window in a one-deep queue. A worker
//! thread decodes that window; a newer step replaces the queued one, and an
//! fast superseded results can be skipped, while a slow decoder still emits progress.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use smartvoice_asr::{AsrRequest, WhisperCppBackend};
use smartvoice_audio::AudioChunk;

use crate::error::BackendError;
use crate::stream::{AsrStream, HotwordDelta, Hypothesis, StreamConfig, StreamStats};

/// Inputs for [`plan_window`]. Times are milliseconds of session audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowInput {
    pub now_ms: u64,
    pub last_step_ms: Option<u64>,
    pub speech_ok: bool,
    pub lock_ms: u64,
    pub hop_ms: u32,
    pub window_ms: u32,
    pub lookback_ms: u32,
    pub min_speech_ms: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowPlan {
    pub start_ms: u64,
    pub end_ms: u64,
}

/// Next draft window, or nothing when this step should not decode.
///
/// The slice is `window_ms` long (capped by lookback), ending at `now_ms`,
/// and never starts before `lock_ms`. The first step waits until both the
/// minimum speech and a full window are in the ring.
pub fn plan_window(input: &WindowInput) -> Option<WindowPlan> {
    if !input.speech_ok || input.hop_ms == 0 || input.window_ms == 0 {
        return None;
    }
    let now = input.now_ms;
    let window = u64::from(input.window_ms);
    let lookback = u64::from(input.lookback_ms);
    let hop = u64::from(input.hop_ms);
    let min_speech = u64::from(input.min_speech_ms);
    if now < min_speech {
        return None;
    }
    if input.lock_ms == 0 && now < window {
        return None;
    }
    if let Some(last) = input.last_step_ms {
        if now.saturating_sub(last) < hop {
            return None;
        }
    }
    let end = now;
    let span = if lookback == 0 {
        window
    } else {
        window.min(lookback)
    };
    let start = input.lock_ms.max(end.saturating_sub(span));
    if end <= start {
        return None;
    }
    Some(WindowPlan {
        start_ms: start,
        end_ms: end,
    })
}

struct Job {
    gen: u64,
    start_ms: u64,
    end_ms: u64,
}

struct StatsInner {
    steps: u64,
    dropped: u64,
    completed: u64,
    sum_ms: u64,
    last_ms: u64,
    window_ms: u32,
}

impl StatsInner {
    fn new(window_ms: u32) -> Self {
        Self {
            steps: 0,
            dropped: 0,
            completed: 0,
            sum_ms: 0,
            last_ms: 0,
            window_ms,
        }
    }

    fn snapshot(&self) -> StreamStats {
        let mean = if self.completed == 0 {
            0
        } else {
            self.sum_ms / self.completed
        };
        let rtf = if self.window_ms == 0 {
            0.0
        } else {
            mean as f32 / self.window_ms as f32
        };
        StreamStats {
            steps: self.steps,
            dropped: self.dropped,
            mean_step_ms: mean,
            last_step_ms: self.last_ms,
            window_ms: self.window_ms,
            rtf,
        }
    }
}

struct Shared {
    pcm: Mutex<Vec<i16>>,
    prompt: Mutex<String>,
    hotwords: Mutex<Vec<String>>,
    language: Option<String>,
    model: String,
    /// One-deep queue. A newer step replaces the queued one. `push_pcm` never
    /// blocks here, even when this slot is full or the worker has gone.
    pending: Mutex<Option<Job>>,
    cv: Condvar,
    stop: AtomicBool,
    /// Polled by the in-flight scripted decoder and mirrored onto whisper.
    cancel: AtomicBool,
    runtime: Option<Arc<WhisperCppBackend>>,
    latest_gen: AtomicU64,
    hyp: Mutex<Option<Hypothesis>>,
    stats: Mutex<StatsInner>,
    decoded: Mutex<Vec<(u64, u64)>>,
    base_hop_ms: u32,
    effective_hop_ms: AtomicU32,
    hold_until_ms: AtomicU64,
    slow_streak: AtomicU32,
    /// Set when release could not wait out the in-flight `whisper_full`.
    abandoned: AtomicBool,
}

type DecodeFn = Box<dyn FnMut(&[i16], u64, u64, &str, &AtomicBool) -> String + Send>;

/// How long release waits for the draft thread after cancelling it.
///
/// Metal does not poll the ggml abort callback during a GPU graph: whisper's
/// scheduler never installs it on the Metal backend, and `ggml_metal_graph_compute`
/// only consults the callback between extra command buffers while a GPU capture
/// is active. The in-flight `whisper_full` therefore runs until the graph
/// returns. Waiting the old 8s slot budget here is the release stall. 800ms
/// covers a CPU encode that does honor the callback (~450ms on an 8s buffer)
/// and gives up when Metal is still inside the graph.
const DRAFT_JOIN_WAIT: std::time::Duration = std::time::Duration::from_millis(800);
/// Consecutive steps slower than the current hop before the draft widens it.
const BACKOFF_STREAK: u32 = 3;
const BACKOFF_MAX_MULT: u32 = 8;

/// Next hop after one draft step.
///
/// `step_ms` longer than the current hop increments the streak. On the third
/// slow step the hop doubles, capped at `8 × base`. A fast step halves it
/// back toward `base`.
pub fn backoff_hop(
    base_hop_ms: u32,
    current_hop_ms: u32,
    slow_streak: u32,
    step_ms: u64,
) -> (u32, u32) {
    let base = base_hop_ms.max(1);
    let current = current_hop_ms.max(base);
    if step_ms > u64::from(current) {
        let streak = slow_streak.saturating_add(1);
        if streak >= BACKOFF_STREAK {
            let hop = current
                .saturating_mul(2)
                .min(base.saturating_mul(BACKOFF_MAX_MULT));
            return (hop, streak);
        }
        return (current, streak);
    }
    if current > base {
        return ((current / 2).max(base), 0);
    }
    (base, 0)
}

enum Decoder {
    Whisper(Arc<WhisperCppBackend>),
    Fun(DecodeFn),
}

/// Latest-only rolling decoder. `push_pcm` does not run whisper.
pub struct RollingStream {
    shared: Arc<Shared>,
    worker: Option<std::thread::JoinHandle<()>>,
    cfg: StreamConfig,
    grow_to_lookback: bool,
    last_step_ms: Option<u64>,
    speech_ok: bool,
    lock_ms: u64,
}

impl RollingStream {
    pub fn whisper(
        runtime: Arc<WhisperCppBackend>,
        model: impl Into<String>,
        cfg: StreamConfig,
    ) -> Self {
        runtime.clear_cancel();
        Self::spawn(cfg, model.into(), Decoder::Whisper(runtime))
    }

    /// Pops one scripted line per decoded window. Used by tests.
    pub fn scripted(lines: Vec<String>, cfg: StreamConfig) -> Self {
        let mut queue = VecDeque::from(lines);
        Self::with_decoder(
            cfg,
            "script",
            move |_pcm, _start, _end, _prompt, _cancel| queue.pop_front().unwrap_or_default(),
        )
    }

    pub fn with_decoder(
        cfg: StreamConfig,
        model: impl Into<String>,
        decode: impl FnMut(&[i16], u64, u64, &str, &AtomicBool) -> String + Send + 'static,
    ) -> Self {
        Self::spawn(cfg, model.into(), Decoder::Fun(Box::new(decode)))
    }

    fn spawn(cfg: StreamConfig, model: String, decoder: Decoder) -> Self {
        let runtime = match &decoder {
            Decoder::Whisper(runtime) => Some(Arc::clone(runtime)),
            Decoder::Fun(_) => None,
        };
        let hop = cfg.hop_ms.max(1);
        let shared = Arc::new(Shared {
            pcm: Mutex::new(Vec::new()),
            prompt: Mutex::new(String::new()),
            hotwords: Mutex::new(cfg.hotwords.clone()),
            language: cfg.language.clone(),
            model,
            pending: Mutex::new(None),
            cv: Condvar::new(),
            stop: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            runtime,
            latest_gen: AtomicU64::new(0),
            hyp: Mutex::new(None),
            stats: Mutex::new(StatsInner::new(cfg.window_ms)),
            decoded: Mutex::new(Vec::new()),
            base_hop_ms: hop,
            effective_hop_ms: AtomicU32::new(hop),
            hold_until_ms: AtomicU64::new(0),
            slow_streak: AtomicU32::new(0),
            abandoned: AtomicBool::new(false),
        });
        let worker_shared = Arc::clone(&shared);
        let worker = std::thread::Builder::new()
            .name("smartvoice-draft".into())
            .spawn(move || worker_loop(worker_shared, decoder))
            .expect("smartvoice-draft");
        Self {
            shared,
            worker: Some(worker),
            cfg,
            last_step_ms: None,
            grow_to_lookback: false,
            speech_ok: false,
            lock_ms: 0,
        }
    }

    /// Start with the configured first window, then give offline recognizers
    /// more sentence context as speech arrives, bounded by the lookback.
    pub fn with_growing_context(mut self) -> Self {
        self.grow_to_lookback = true;
        self
    }

    pub fn decoded_windows(&self) -> Vec<(u64, u64)> {
        self.shared
            .decoded
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }

    fn schedule(&mut self, now_ms: u64) {
        let hold = self.shared.hold_until_ms.load(Ordering::SeqCst);
        if now_ms < hold {
            return;
        }
        let hop = self
            .shared
            .effective_hop_ms
            .load(Ordering::SeqCst)
            .max(self.cfg.hop_ms.max(1));
        let window_ms = if self.grow_to_lookback {
            self.cfg
                .window_ms
                .max(u64::from(self.cfg.lookback_ms).min(now_ms) as u32)
        } else {
            self.cfg.window_ms
        };
        let plan = plan_window(&WindowInput {
            now_ms,
            last_step_ms: self.last_step_ms,
            speech_ok: self.speech_ok,
            lock_ms: self.lock_ms,
            hop_ms: hop,
            window_ms,
            lookback_ms: self.cfg.lookback_ms,
            min_speech_ms: self.cfg.min_speech_ms,
        });
        let Some(plan) = plan else {
            return;
        };
        stream_trace(&format!(
            "step=draft-schedule start_ms={} end_ms={} speech_ok={}",
            plan.start_ms, plan.end_ms, self.speech_ok as u8
        ));
        self.last_step_ms = Some(plan.end_ms);
        let gen = self.shared.latest_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let mut pending = self
            .shared
            .pending
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if pending.is_some() {
            let mut stats = self
                .shared
                .stats
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            stats.dropped += 1;
        }
        *pending = Some(Job {
            gen,
            start_ms: plan.start_ms,
            end_ms: plan.end_ms,
        });
        self.shared.cv.notify_one();
    }
}

impl Drop for RollingStream {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn worker_loop(shared: Arc<Shared>, mut decoder: Decoder) {
    loop {
        let job = {
            let mut pending = shared.pending.lock().unwrap_or_else(|err| err.into_inner());
            loop {
                if let Some(job) = pending.take() {
                    break job;
                }
                if shared.stop.load(Ordering::SeqCst) {
                    return;
                }
                pending = shared
                    .cv
                    .wait(pending)
                    .unwrap_or_else(|err| err.into_inner());
            }
        };
        if shared.stop.load(Ordering::SeqCst) || shared.cancel.load(Ordering::SeqCst) {
            let mut stats = shared.stats.lock().unwrap_or_else(|err| err.into_inner());
            stats.dropped += 1;
            if shared.stop.load(Ordering::SeqCst) {
                return;
            }
            continue;
        }
        let pcm = {
            let samples = shared.pcm.lock().unwrap_or_else(|err| err.into_inner());
            let start = ms_to_samples(job.start_ms).min(samples.len());
            let end = ms_to_samples(job.end_ms).min(samples.len());
            if end <= start {
                Vec::new()
            } else {
                samples[start..end].to_vec()
            }
        };
        if pcm.is_empty() {
            continue;
        }
        stream_trace(&format!(
            "step=draft-decode start_ms={} end_ms={} samples={}",
            job.start_ms,
            job.end_ms,
            pcm.len()
        ));
        shared
            .decoded
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push((job.start_ms, job.end_ms));
        let started = Instant::now();
        let text = run_decoder(&mut decoder, &shared, &pcm, job.start_ms, job.end_ms);
        let step_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        stream_trace(&format!(
            "step=draft-step start_ms={} end_ms={} step_ms={step_ms} samples={}",
            job.start_ms,
            job.end_ms,
            pcm.len()
        ));
        note_step_pace(&shared, step_ms, job.end_ms);
        let stale = shared.latest_gen.load(Ordering::SeqCst) != job.gen;
        let trimmed = text.trim().to_string();
        // A serial decoder that takes longer than a hop will always have newer
        // audio queued. Its completed view is still newer than any published view.
        let behind = step_ms >= u64::from(shared.base_hop_ms);
        let published = (!stale || behind) && !trimmed.is_empty()
            && !shared.cancel.load(Ordering::SeqCst) && !shared.stop.load(Ordering::SeqCst);
        if published {
            *shared.hyp.lock().unwrap_or_else(|err| err.into_inner()) = Some(Hypothesis {
                region_start_ms: job.start_ms,
                region_end_ms: Some(job.end_ms),
                text: trimmed,
                is_final: false,
                model: shared.model.clone(),
                decode_ms: step_ms,
            });
        }
        let mut stats = shared.stats.lock().unwrap_or_else(|err| err.into_inner());
        stats.completed += 1;
        stats.sum_ms = stats.sum_ms.saturating_add(step_ms);
        stats.last_ms = step_ms;
        if published {
            stats.steps += 1;
        }
        if stale && !published {
            stats.dropped += 1;
        }
    }
}

fn note_step_pace(shared: &Shared, step_ms: u64, audio_end_ms: u64) {
    let current = shared.effective_hop_ms.load(Ordering::SeqCst);
    let streak = shared.slow_streak.load(Ordering::SeqCst);
    let (hop, next_streak) = backoff_hop(shared.base_hop_ms, current, streak, step_ms);
    shared.slow_streak.store(next_streak, Ordering::SeqCst);
    shared.effective_hop_ms.store(hop, Ordering::SeqCst);
    if hop <= current {
        return;
    }
    shared.hold_until_ms.store(
        audio_end_ms.saturating_add(u64::from(hop)),
        Ordering::SeqCst,
    );
    let dropped = {
        let mut pending = shared.pending.lock().unwrap_or_else(|err| err.into_inner());
        pending.take().is_some()
    };
    if dropped {
        let mut stats = shared.stats.lock().unwrap_or_else(|err| err.into_inner());
        stats.dropped += 1;
    }
    if stream_log_enabled() {
        eprintln!(
            "smartvoice: draft backoff hop_ms={hop} after slow_steps={next_streak} last_step_ms={step_ms}"
        );
    }
}

fn run_decoder(
    decoder: &mut Decoder,
    shared: &Shared,
    pcm: &[i16],
    start_ms: u64,
    end_ms: u64,
) -> String {
    let prompt = shared
        .prompt
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clone();
    let hotwords = shared
        .hotwords
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clone();
    match decoder {
        Decoder::Whisper(runtime) => {
            let audio = AudioChunk {
                sample_rate_hz: 16_000,
                channels: 1,
                pcm: pcm.to_vec(),
            };
            let req = AsrRequest {
                language_hint: shared.language.clone(),
                hotwords,
                initial_prompt: (!prompt.is_empty()).then_some(prompt),
            };
            match runtime.transcribe_draft(&audio, &req) {
                Ok(transcript) => transcript.text,
                Err(err) => {
                    eprintln!("smartvoice: draft decode skipped ({err})");
                    String::new()
                }
            }
        }
        Decoder::Fun(fun) => fun(pcm, start_ms, end_ms, &prompt, &shared.cancel),
    }
}

fn stream_trace(step: &str) {
    if !stream_log_enabled() {
        return;
    }
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    eprintln!("smartvoice: t={t} {step}");
}

fn stream_log_enabled() -> bool {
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

fn ms_to_samples(ms: u64) -> usize {
    (ms as u128 * 16_000 / 1000) as usize
}

#[async_trait::async_trait]
impl AsrStream for RollingStream {
    async fn push(&mut self, frame: &[i16], t0_ms: u64) -> Result<(), BackendError> {
        self.push_pcm(frame, t0_ms)
    }

    async fn poll(&mut self) -> Result<Option<Hypothesis>, BackendError> {
        self.poll_hyp()
    }

    fn update_hotwords(&mut self, delta: &HotwordDelta) {
        let mut hotwords = self
            .shared
            .hotwords
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        for word in &delta.add {
            if !word.is_empty() && !hotwords.iter().any(|have| have == word) {
                hotwords.push(word.clone());
            }
        }
        hotwords.retain(|word| !delta.remove.iter().any(|gone| gone == word));
    }

    async fn cancel(&mut self) {
        self.shutdown();
    }

    fn push_pcm(&mut self, frame: &[i16], _t0_ms: u64) -> Result<(), BackendError> {
        if frame.is_empty() || self.shared.stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        let now_ms = {
            let mut pcm = self
                .shared
                .pcm
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            pcm.extend_from_slice(frame);
            pcm.len() as u64 * 1000 / 16_000
        };
        self.schedule(now_ms);
        Ok(())
    }

    fn poll_hyp(&mut self) -> Result<Option<Hypothesis>, BackendError> {
        Ok(self
            .shared
            .hyp
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .take())
    }

    fn set_speech(&mut self, ok: bool) {
        self.speech_ok = ok;
    }

    fn set_lock_ms(&mut self, ms: u64) {
        self.lock_ms = ms;
    }

    fn set_prompt(&mut self, prompt: &str) {
        *self
            .shared
            .prompt
            .lock()
            .unwrap_or_else(|err| err.into_inner()) = prompt.to_string();
    }

    fn stats(&self) -> StreamStats {
        self.shared
            .stats
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .snapshot()
    }

    fn abandoned(&self) -> bool {
        self.shared.abandoned.load(Ordering::SeqCst)
    }

    fn shutdown(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.cancel.store(true, Ordering::SeqCst);
        if let Some(runtime) = &self.shared.runtime {
            runtime.request_cancel();
        }
        let dropped_pending = {
            let mut pending = self
                .shared
                .pending
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            pending.take().is_some()
        };
        if dropped_pending {
            let mut stats = self
                .shared
                .stats
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            stats.dropped += 1;
        }
        self.shared.cv.notify_all();
        if let Some(worker) = self.worker.take() {
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            std::thread::Builder::new()
                .name("smartvoice-draft-join".into())
                .spawn(move || {
                    let _ = worker.join();
                    let _ = done_tx.send(());
                })
                .expect("smartvoice-draft-join");
            if done_rx.recv_timeout(DRAFT_JOIN_WAIT).is_err() {
                self.shared.abandoned.store(true, Ordering::SeqCst);
                eprintln!(
                    "smartvoice: draft worker still in whisper after {}ms; release will not wait",
                    DRAFT_JOIN_WAIT.as_millis()
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::AsrStream;
    use std::sync::mpsc;
    use std::time::Duration;

    fn cfg() -> StreamConfig {
        StreamConfig::default()
    }

    fn pcm_ms(ms: u64) -> Vec<i16> {
        vec![1; (ms as usize) * 16]
    }

    fn wait_hyp(stream: &mut RollingStream) -> Hypothesis {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(hyp) = stream.poll_hyp().unwrap() {
                return hyp;
            }
            if Instant::now() > deadline {
                panic!("timed out, decoded={:?}", stream.decoded_windows());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn base_input() -> WindowInput {
        WindowInput {
            now_ms: 0,
            last_step_ms: None,
            speech_ok: true,
            lock_ms: 0,
            hop_ms: 400,
            window_ms: 1_200,
            lookback_ms: 8_000,
            min_speech_ms: 280,
        }
    }

    #[test]
    fn window_is_1200_every_400_and_respects_lock() {
        let base = base_input();
        assert!(plan_window(&WindowInput {
            now_ms: 1_199,
            ..base
        })
        .is_none());
        assert_eq!(
            plan_window(&WindowInput {
                now_ms: 1_200,
                ..base
            })
            .unwrap(),
            WindowPlan {
                start_ms: 0,
                end_ms: 1_200
            }
        );
        assert!(plan_window(&WindowInput {
            now_ms: 1_500,
            last_step_ms: Some(1_200),
            ..base
        })
        .is_none());
        assert_eq!(
            plan_window(&WindowInput {
                now_ms: 1_600,
                last_step_ms: Some(1_200),
                ..base
            })
            .unwrap(),
            WindowPlan {
                start_ms: 400,
                end_ms: 1_600
            }
        );
        assert!(plan_window(&WindowInput {
            now_ms: 2_000,
            speech_ok: false,
            ..base
        })
        .is_none());
        assert!(plan_window(&WindowInput {
            now_ms: 200,
            ..base
        })
        .is_none());
        assert_eq!(
            plan_window(&WindowInput {
                now_ms: 5_000,
                last_step_ms: Some(4_500),
                lock_ms: 4_200,
                ..base
            })
            .unwrap(),
            WindowPlan {
                start_ms: 4_200,
                end_ms: 5_000
            }
        );
    }

    #[test]
    fn scripted_decoder_emits_windows_in_order() {
        let mut lines = VecDeque::from(["今天通付".to_string(), "今天通付微电".to_string()]);
        let mut stream =
            RollingStream::with_decoder(cfg(), "script", move |_pcm, _s, _e, _p, _cancel| {
                lines.pop_front().unwrap_or_default()
            });
        stream.set_speech(true);
        stream.push_pcm(&pcm_ms(1_200), 0).unwrap();
        let first = wait_hyp(&mut stream);
        assert_eq!(first.text, "今天通付");
        assert_eq!(first.region_start_ms, 0);
        assert_eq!(first.model, "script");

        stream.push_pcm(&pcm_ms(400), 1_200).unwrap();
        let second = wait_hyp(&mut stream);
        assert_eq!(second.text, "今天通付微电");
        assert_eq!(second.region_start_ms, 400);

        stream.push_pcm(&pcm_ms(300), 1_600).unwrap();
        std::thread::sleep(Duration::from_millis(80));
        assert!(stream.poll_hyp().unwrap().is_none());
        assert_eq!(stream.decoded_windows(), vec![(0, 1_200), (400, 1_600)]);
        stream.shutdown();
    }

    #[test]
    fn slow_completed_window_is_visible_while_the_next_one_decodes() {
        let (start_tx, start_rx) = mpsc::channel();
        let (finish_tx, finish_rx) = mpsc::channel();
        let mut config = cfg();
        config.hop_ms = 20;
        let mut stream = RollingStream::with_decoder(config, "script", move |_, _, end, _, _| {
            start_tx.send(end).unwrap();
            let _ = finish_rx.recv_timeout(Duration::from_secs(2));
            end.to_string()
        });
        stream.set_speech(true);
        stream.push_pcm(&pcm_ms(1200), 0).unwrap();
        assert_eq!(start_rx.recv_timeout(Duration::from_secs(2)).unwrap(), 1200);
        stream.push_pcm(&pcm_ms(400), 1200).unwrap();
        std::thread::sleep(Duration::from_millis(35));
        finish_tx.send(()).unwrap();
        assert_eq!(wait_hyp(&mut stream).text, "1200");
        assert_eq!(start_rx.recv_timeout(Duration::from_secs(2)).unwrap(), 1600);
        finish_tx.send(()).unwrap();
        assert_eq!(wait_hyp(&mut stream).text, "1600");
    }

    #[test]
    fn stale_steps_are_dropped_while_a_decode_is_in_flight() {
        let (tx, rx) = mpsc::channel::<()>();
        let started = Arc::new(AtomicBool::new(false));
        let started_flag = Arc::clone(&started);
        let mut stream =
            RollingStream::with_decoder(cfg(), "script", move |_pcm, start, end, _p, _cancel| {
                if started_flag
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
                {
                    let _ = rx.recv_timeout(Duration::from_secs(2));
                }
                format!("{start}-{end}")
            });
        stream.set_speech(true);
        stream.push_pcm(&pcm_ms(1_200), 0).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !started.load(Ordering::SeqCst) {
            if Instant::now() > deadline {
                panic!("decoder did not start");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        stream.push_pcm(&pcm_ms(400), 1_200).unwrap();
        stream.push_pcm(&pcm_ms(400), 1_600).unwrap();
        tx.send(()).unwrap();
        let hyp = wait_hyp(&mut stream);
        assert_eq!(hyp.text, "800-2000");
        assert_eq!(hyp.region_start_ms, 800);
        assert!(stream.poll_hyp().unwrap().is_none());
        assert_eq!(stream.decoded_windows(), vec![(0, 1_200), (800, 2_000)]);
        let stats = stream.stats();
        assert_eq!(stats.steps, 1);
        assert!(stats.dropped >= 1, "dropped {}", stats.dropped);
        stream.shutdown();
    }

    #[test]
    fn hop_backs_off_after_three_slow_steps_and_eases_down() {
        assert_eq!(backoff_hop(400, 400, 0, 500), (400, 1));
        assert_eq!(backoff_hop(400, 400, 1, 500), (400, 2));
        assert_eq!(backoff_hop(400, 400, 2, 500), (800, 3));
        assert_eq!(backoff_hop(400, 800, 3, 900), (1_600, 4));
        assert_eq!(backoff_hop(400, 3_200, 6, 4_000).0, 3_200);
        assert_eq!(backoff_hop(400, 1_600, 4, 100), (800, 0));
        assert_eq!(backoff_hop(400, 800, 0, 100), (400, 0));
    }

    /// Release while a draft step is inside decode and the one-deep queue is full.
    ///
    /// Without cancel-before-join this blocks in `shutdown` until the decoder's
    /// own deadline, and `recv_timeout` fails. The queue must not be a blocking
    /// send: `push_pcm` returns while the worker is still in the first step.
    #[test]
    fn release_aborts_an_in_flight_step_and_drops_a_full_queue() {
        let started = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let saw_cancel = Arc::new(AtomicBool::new(false));
        let started_flag = Arc::clone(&started);
        let finished_flag = Arc::clone(&finished);
        let saw = Arc::clone(&saw_cancel);
        let mut stream =
            RollingStream::with_decoder(cfg(), "script", move |_pcm, _start, _end, _p, cancel| {
                if started_flag
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
                {
                    return "queued-step-ran".into();
                }
                let deadline = Instant::now() + Duration::from_secs(8);
                while !cancel.load(Ordering::SeqCst) {
                    if Instant::now() > deadline {
                        return String::new();
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                saw.store(true, Ordering::SeqCst);
                finished_flag.store(true, Ordering::SeqCst);
                "aborted".into()
            });
        stream.set_speech(true);
        stream.push_pcm(&pcm_ms(1_200), 0).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !started.load(Ordering::SeqCst) {
            if Instant::now() > deadline {
                panic!("decoder did not start");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let pushed = Instant::now();
        stream.push_pcm(&pcm_ms(400), 1_200).unwrap();
        stream.push_pcm(&pcm_ms(400), 1_600).unwrap();
        assert!(
            pushed.elapsed() < Duration::from_millis(200),
            "push blocked on a full draft queue after {}ms",
            pushed.elapsed().as_millis()
        );
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            stream.shutdown();
            let _ = tx.send((stream.decoded_windows(), stream.stats(), stream.abandoned()));
        });
        let (windows, stats, abandoned) =
            rx.recv_timeout(Duration::from_secs(2)).unwrap_or_else(|_| {
                panic!("release hung while a draft step was in flight and the queue was full");
            });
        assert!(
            saw_cancel.load(Ordering::SeqCst),
            "in-flight draft was not aborted"
        );
        assert!(finished.load(Ordering::SeqCst));
        assert!(!abandoned, "worker was abandoned instead of aborted");
        assert_eq!(windows, vec![(0, 1_200)]);
        assert!(stats.dropped >= 1, "queued step was not dropped: {stats:?}");
    }
}
