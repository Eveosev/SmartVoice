//! Rolling whisper draft decoder.
//!
//! Capture never calls into whisper. `push_pcm` only appends samples and, when
//! the hop is due, leaves the newest window in a one-deep queue. A worker
//! thread decodes that window; a newer step replaces the queued one, and an
//! in-flight result is dropped when a later step has already been scheduled.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
    pending: Mutex<Option<Job>>,
    cv: Condvar,
    stop: AtomicBool,
    latest_gen: AtomicU64,
    hyp: Mutex<Option<Hypothesis>>,
    stats: Mutex<StatsInner>,
    decoded: Mutex<Vec<(u64, u64)>>,
}

type DecodeFn = Box<dyn FnMut(&[i16], u64, u64, &str) -> String + Send>;

enum Decoder {
    Whisper(Arc<WhisperCppBackend>),
    Fun(DecodeFn),
}

/// Latest-only rolling decoder. `push_pcm` does not run whisper.
pub struct RollingStream {
    shared: Arc<Shared>,
    worker: Option<std::thread::JoinHandle<()>>,
    cfg: StreamConfig,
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
        Self::spawn(cfg, model.into(), Decoder::Whisper(runtime))
    }

    /// Pops one scripted line per decoded window. Used by tests.
    pub fn scripted(lines: Vec<String>, cfg: StreamConfig) -> Self {
        let mut queue = VecDeque::from(lines);
        Self::with_decoder(cfg, "script", move |_pcm, _start, _end, _prompt| {
            queue.pop_front().unwrap_or_default()
        })
    }

    pub fn with_decoder(
        cfg: StreamConfig,
        model: impl Into<String>,
        decode: impl FnMut(&[i16], u64, u64, &str) -> String + Send + 'static,
    ) -> Self {
        Self::spawn(cfg, model.into(), Decoder::Fun(Box::new(decode)))
    }

    fn spawn(cfg: StreamConfig, model: String, decoder: Decoder) -> Self {
        let shared = Arc::new(Shared {
            pcm: Mutex::new(Vec::new()),
            prompt: Mutex::new(String::new()),
            hotwords: Mutex::new(cfg.hotwords.clone()),
            language: cfg.language.clone(),
            model,
            pending: Mutex::new(None),
            cv: Condvar::new(),
            stop: AtomicBool::new(false),
            latest_gen: AtomicU64::new(0),
            hyp: Mutex::new(None),
            stats: Mutex::new(StatsInner::new(cfg.window_ms)),
            decoded: Mutex::new(Vec::new()),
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
            speech_ok: false,
            lock_ms: 0,
        }
    }

    pub fn decoded_windows(&self) -> Vec<(u64, u64)> {
        self.shared
            .decoded
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }

    fn schedule(&mut self, now_ms: u64) {
        let plan = plan_window(&WindowInput {
            now_ms,
            last_step_ms: self.last_step_ms,
            speech_ok: self.speech_ok,
            lock_ms: self.lock_ms,
            hop_ms: self.cfg.hop_ms,
            window_ms: self.cfg.window_ms,
            lookback_ms: self.cfg.lookback_ms,
            min_speech_ms: self.cfg.min_speech_ms,
        });
        let Some(plan) = plan else {
            return;
        };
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
        shared
            .decoded
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push((job.start_ms, job.end_ms));
        let started = Instant::now();
        let text = run_decoder(&mut decoder, &shared, &pcm, job.start_ms, job.end_ms);
        let step_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let stale = shared.latest_gen.load(Ordering::SeqCst) != job.gen;
        let trimmed = text.trim().to_string();
        let published = !stale && !trimmed.is_empty();
        if published {
            *shared.hyp.lock().unwrap_or_else(|err| err.into_inner()) = Some(Hypothesis {
                region_start_ms: job.start_ms,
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
        if stale {
            stats.dropped += 1;
        }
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
        Decoder::Fun(fun) => fun(pcm, start_ms, end_ms, &prompt),
    }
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

    fn shutdown(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        {
            let mut pending = self
                .shared
                .pending
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            *pending = None;
        }
        self.shared.cv.notify_all();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let mut stream = RollingStream::with_decoder(cfg(), "script", move |_pcm, _s, _e, _p| {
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
    fn stale_steps_are_dropped_while_a_decode_is_in_flight() {
        let (tx, rx) = mpsc::channel::<()>();
        let started = Arc::new(AtomicBool::new(false));
        let started_flag = Arc::clone(&started);
        let mut stream =
            RollingStream::with_decoder(cfg(), "script", move |_pcm, start, end, _p| {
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
}
