//! Feeder for rolling whisper. It polls the capture ring, asks the draft
//! stream for a hypothesis, and folds that into the stable aligner.
//!
//! The overlay is M1-8. This module only records `dictation-partial` events
//! and, when asked, logs them.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use serde::Serialize;
use smartvoice_audio::{CaptureView, VadEvent};
use smartvoice_backend::{first_present_ggml, AsrStream, StreamStats};

use crate::align::{char_distance, StableAligner};
use crate::tokenize;
use crate::Revision;

/// Shown when the draft file is missing and this press uses the main whisper model.
pub const DRAFT_MAIN_NOTICE: &str = "实时小模型还没下载，这次用主模型边说边出字";

#[derive(Debug, Clone, Serialize)]
pub struct PartialEvent {
    pub session_id: String,
    pub seq: u64,
    pub locked: String,
    pub tentative: String,
    pub partial: String,
    pub revisions: Vec<Revision>,
    pub elapsed_ms: u64,
    pub model: String,
    pub step_ms: u64,
}

#[derive(Clone)]
pub struct RollingReport {
    pub stream_text: String,
    pub stats: StreamStats,
    /// The draft thread was still inside whisper when release stopped waiting.
    pub draft_abandoned: bool,
}

pub struct RollingHandle {
    stop: Arc<AtomicBool>,
    events: Arc<Mutex<Vec<PartialEvent>>>,
    stream_text: Arc<Mutex<String>>,
    stats: Arc<Mutex<StreamStats>>,
    abandoned: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl RollingHandle {
    pub fn take_events(&self) -> Vec<PartialEvent> {
        let mut events = self.events.lock().unwrap_or_else(|err| err.into_inner());
        std::mem::take(&mut *events)
    }

    pub fn report(&self) -> RollingReport {
        RollingReport {
            stream_text: self
                .stream_text
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .clone(),
            stats: *self.stats.lock().unwrap_or_else(|err| err.into_inner()),
            draft_abandoned: self.abandoned.load(Ordering::SeqCst),
        }
    }

    pub fn join(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }

    /// Ask the feeder to stop, and do not wait for the whisper call it is in.
    /// The join runs on `smartvoice-draft-detach` so release can return.
    pub fn detach(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.join.take() {
            let _ = std::thread::Builder::new()
                .name("smartvoice-draft-detach".into())
                .spawn(move || {
                    let _ = handle.join();
                });
        }
    }
}

impl Drop for RollingHandle {
    fn drop(&mut self) {
        self.join();
    }
}

pub struct RollingLaunch {
    pub view: CaptureView,
    pub stream: Box<dyn AsrStream>,
    pub prompt: String,
    pub confirm: u8,
    pub lookback_ms: u64,
    pub revision_enabled: bool,
    pub session_id: String,
}

pub fn spawn_rolling(launch: RollingLaunch) -> RollingHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let events = Arc::new(Mutex::new(Vec::new()));
    let stream_text = Arc::new(Mutex::new(String::new()));
    let stats = Arc::new(Mutex::new(StreamStats::default()));
    let abandoned = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    let events_slot = Arc::clone(&events);
    let text_slot = Arc::clone(&stream_text);
    let stats_slot = Arc::clone(&stats);
    let abandoned_slot = Arc::clone(&abandoned);
    let join = std::thread::Builder::new()
        .name("smartvoice-rolling".into())
        .spawn(move || {
            run_feeder(
                launch,
                &stop_flag,
                &events_slot,
                &text_slot,
                &stats_slot,
                &abandoned_slot,
            );
        })
        .ok();
    if join.is_none() {
        eprintln!("smartvoice: rolling not started (thread)");
    }
    RollingHandle {
        stop,
        events,
        stream_text,
        stats,
        abandoned,
        join,
    }
}

fn run_feeder(
    mut launch: RollingLaunch,
    stop: &AtomicBool,
    events: &Mutex<Vec<PartialEvent>>,
    stream_text: &Mutex<String>,
    stats_slot: &Mutex<StreamStats>,
    abandoned: &AtomicBool,
) {
    let mut aligner = StableAligner::new(launch.confirm.max(1), launch.lookback_ms);
    aligner.set_revision_enabled(launch.revision_enabled);
    let mut seq = 0u64;
    let mut speech_ok = false;
    let mut lock_ms = 0u64;
    let mut step_ms = 0u64;
    let mut model = String::new();
    let mut last_key = String::new();
    launch.stream.set_prompt(&launch.prompt);

    while !stop.load(Ordering::SeqCst) && launch.view.is_running() {
        let delta = launch.view.poll_delta();
        for event in delta.events {
            match event {
                VadEvent::SpeechStart { .. } => {
                    speech_ok = true;
                    stream_trace("step=vad-speech-start");
                }
                VadEvent::SpeechEnd {
                    t_ms,
                    pause_ms,
                    long_pause,
                } => {
                    speech_ok = false;
                    if long_pause {
                        let start = t_ms.saturating_sub(pause_ms);
                        aligner.note_long_pause(start);
                        lock_ms = lock_ms.max(start);
                    }
                }
            }
        }
        let now = delta.len_ms;
        aligner.tick(now);
        lock_ms = lock_ms.max(aligner.locked_until_ms());
        launch.stream.set_speech(speech_ok);
        launch.stream.set_lock_ms(lock_ms);
        launch
            .stream
            .set_prompt(&prompt_with_tail(&launch.prompt, &aligner));
        if !delta.pcm.is_empty() {
            if let Err(err) = launch.stream.push_pcm(&delta.pcm, delta.t0_ms) {
                eprintln!("smartvoice: draft push skipped ({err})");
            }
        }
        match launch.stream.poll_hyp() {
            Ok(Some(hyp)) => {
                step_ms = hyp.decode_ms;
                model = hyp.model;
                let units = tokenize(&hyp.text);
                if let Some(end) = hyp.region_end_ms {
                    aligner.update_window(units, hyp.region_start_ms, end);
                } else {
                    aligner.update(units, hyp.region_start_ms);
                }
            }
            Ok(None) => {}
            Err(err) => eprintln!("smartvoice: draft poll skipped ({err})"),
        }
        publish_if_changed(PublishCtx {
            aligner: &aligner,
            last_key: &mut last_key,
            seq: &mut seq,
            elapsed_ms: now,
            step_ms,
            model: &model,
            session_id: &launch.session_id,
            events,
        });
        // Release reads this without joining, so a hallucination can be
        // discarded before the in-flight draft returns.
        *stream_text.lock().unwrap_or_else(|err| err.into_inner()) = aligner.stream_text();
        std::thread::sleep(Duration::from_millis(20));
    }

    let exit_running = launch.view.is_running();
    let exit_stop = stop.load(Ordering::SeqCst);
    launch.stream.shutdown();
    abandoned.store(launch.stream.abandoned(), Ordering::SeqCst);
    let stats = launch.stream.stats();
    *stream_text.lock().unwrap_or_else(|err| err.into_inner()) = aligner.stream_text();
    *stats_slot.lock().unwrap_or_else(|err| err.into_inner()) = stats;
    if stream_log_enabled() {
        eprintln!(
            "smartvoice: rolling steps={} dropped={} mean_step_ms={} last_step_ms={} window_ms={} rtf={:.3} exit_running={} exit_stop={}",
            stats.steps,
            stats.dropped,
            stats.mean_step_ms,
            stats.last_step_ms,
            stats.window_ms,
            stats.rtf,
            u8::from(exit_running),
            u8::from(exit_stop)
        );
    }
}

fn prompt_with_tail(base: &str, aligner: &StableAligner) -> String {
    let tail = tail_chars(&aligner.layers().locked, 64);
    if tail.is_empty() {
        return base.to_string();
    }
    if base.is_empty() {
        return tail;
    }
    format!("{base}\n{tail}")
}

fn tail_chars(text: &str, n: usize) -> String {
    let count = text.chars().count();
    if count <= n {
        return text.to_string();
    }
    text.chars().skip(count - n).collect()
}

struct PublishCtx<'a> {
    aligner: &'a StableAligner,
    last_key: &'a mut String,
    seq: &'a mut u64,
    elapsed_ms: u64,
    step_ms: u64,
    model: &'a str,
    session_id: &'a str,
    events: &'a Mutex<Vec<PartialEvent>>,
}

fn publish_if_changed(ctx: PublishCtx<'_>) {
    let PublishCtx {
        aligner,
        last_key,
        seq,
        elapsed_ms,
        step_ms,
        model,
        session_id,
        events,
    } = ctx;
    let layers = aligner.layers();
    if layers.locked.is_empty() && layers.tentative.is_empty() && layers.partial.is_empty() {
        return;
    }
    let key = format!(
        "{}\n{}\n{}\n{}",
        layers.locked,
        layers.tentative,
        layers.partial,
        fmt_revisions(&layers.revisions)
    );
    if key == *last_key {
        return;
    }
    *last_key = key;
    *seq += 1;
    let event = PartialEvent {
        session_id: session_id.to_string(),
        seq: *seq,
        locked: layers.locked.clone(),
        tentative: layers.tentative.clone(),
        partial: layers.partial.clone(),
        revisions: layers.revisions.clone(),
        elapsed_ms,
        model: model.to_string(),
        step_ms,
    };
    log_partial(&event);
    events
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push(event);
}

fn fmt_revisions(revisions: &[Revision]) -> String {
    if revisions.is_empty() {
        return "0".to_string();
    }
    revisions
        .iter()
        .map(|rev| format!("{}→{}", rev.old, rev.new))
        .collect::<Vec<_>>()
        .join(",")
}

fn log_partial(event: &PartialEvent) {
    if !stream_log_enabled() {
        return;
    }
    eprintln!(
        "smartvoice: partial seq={} locked={} tentative={} partial={} revisions={} model={} step_ms={}",
        event.seq,
        event.locked,
        event.tentative,
        event.partial,
        fmt_revisions(&event.revisions),
        event.model,
        event.step_ms
    );
}

pub fn log_stream_vs_final(report: &RollingReport, final_text: &str) {
    if !stream_log_enabled() {
        return;
    }
    let diff = char_distance(&report.stream_text, final_text);
    let stats = report.stats;
    eprintln!(
        "smartvoice: rolling stream_vs_final_chars={diff} steps={} dropped={} mean_step_ms={} last_step_ms={} window_ms={} rtf={:.3} stream={} final={final_text}",
        stats.steps,
        stats.dropped,
        stats.mean_step_ms,
        stats.last_step_ms,
        stats.window_ms,
        stats.rtf,
        report.stream_text
    );
}

pub fn stream_trace(step: &str) {
    if !stream_log_enabled() {
        return;
    }
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    eprintln!("smartvoice: t={t} {step}");
}

pub fn stream_log_enabled() -> bool {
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

pub struct DraftPick {
    pub path: PathBuf,
    pub model_name: String,
    pub used_main: bool,
}

pub fn pick_draft_model(
    draft_id: &str,
    main_id: &str,
    search: &smartvoice_asr::ModelSearch,
) -> Option<DraftPick> {
    if let Some(path) = real_ggml(draft_id, search) {
        return Some(DraftPick {
            path,
            model_name: draft_id.to_string(),
            used_main: false,
        });
    }
    let path = real_ggml(main_id, search)?;
    Some(DraftPick {
        path,
        model_name: main_id.to_string(),
        used_main: true,
    })
}

fn real_ggml(id: &str, search: &smartvoice_asr::ModelSearch) -> Option<PathBuf> {
    let path = first_present_ggml(id, search)?;
    smartvoice_asr::looks_like_whisper_model(&path).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use smartvoice_asr::{looks_like_whisper_model, ModelSearch};
    use smartvoice_audio::AudioCapture;
    use smartvoice_backend::{RollingStream, StreamConfig};
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    fn pcm_ms(ms: u64) -> Vec<i16> {
        vec![1; (ms as usize) * 16]
    }

    fn wait_hyp(stream: &mut RollingStream) -> smartvoice_backend::Hypothesis {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(hyp) = stream.poll_hyp().unwrap() {
                return hyp;
            }
            if Instant::now() > deadline {
                panic!("timed out waiting for a hypothesis");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn scripted_decoder_feeds_aligner_layers() {
        use std::collections::VecDeque;
        let mut lines = VecDeque::from([
            "今天通付".to_string(),
            "今天通付微电发布".to_string(),
            "今天通富微电发布了".to_string(),
            "今天通富微电发布了三季".to_string(),
        ]);
        let mut stream = RollingStream::with_decoder(
            StreamConfig::default(),
            "script",
            move |_pcm, _s, _e, _p, _cancel| lines.pop_front().unwrap_or_default(),
        );
        stream.set_speech(true);
        let mut aligner = StableAligner::new(2, 8_000);
        stream.push_pcm(&pcm_ms(1_200), 0).unwrap();
        let first = wait_hyp(&mut stream);
        let layers = aligner.update(tokenize(&first.text), first.region_start_ms);
        assert_eq!(first.region_start_ms, 0);
        assert_eq!(layers.partial, "今天通付");
        assert!(layers.revisions.is_empty());

        stream.push_pcm(&pcm_ms(400), 1_200).unwrap();
        let second = wait_hyp(&mut stream);
        assert_eq!(second.region_start_ms, 400);
        let layers = aligner.update(tokenize(&second.text), 0);
        assert_eq!(second.text, "今天通付微电发布");
        assert_eq!(layers.tentative, "今天通付");

        stream.push_pcm(&pcm_ms(400), 1_600).unwrap();
        let third = wait_hyp(&mut stream);
        let layers = aligner.update(tokenize(&third.text), 0);
        assert!(layers.revisions.is_empty());
        assert_eq!(layers.tentative, "今天通付");

        stream.push_pcm(&pcm_ms(400), 2_000).unwrap();
        let fourth = wait_hyp(&mut stream);
        let layers = aligner.update(tokenize(&fourth.text), 0);
        assert_eq!(layers.revisions[0].old, "通付");
        assert_eq!(layers.revisions[0].new, "通富");
        assert!(layers.tentative.starts_with("今天通富"));
        let event = PartialEvent {
            session_id: "s".into(),
            seq: 4,
            locked: layers.locked.clone(),
            tentative: layers.tentative.clone(),
            partial: layers.partial.clone(),
            revisions: layers.revisions.clone(),
            elapsed_ms: 2_400,
            model: fourth.model,
            step_ms: fourth.decode_ms,
        };
        assert_eq!(event.revisions[0].old, "通付");
        assert_eq!(event.model, "script");
        stream.shutdown();
    }

    #[test]
    fn feeder_emits_a_partial_from_injected_audio() {
        let capture = AudioCapture::new();
        capture.set_running_for_test(true);
        let mut tone = vec![0i16; 3_200];
        tone.extend((0..25_600).map(|i| {
            let s = (i as f32 * 220.0 * std::f32::consts::TAU / 16_000.0).sin() * 0.3;
            (s * 32767.0) as i16
        }));
        capture.inject_16k_for_test(&tone);
        let stream = RollingStream::scripted(vec!["今天通付".into()], StreamConfig::default());
        let handle = spawn_rolling(RollingLaunch {
            view: capture.view(),
            stream: Box::new(stream),
            prompt: String::new(),
            confirm: 2,
            lookback_ms: 8_000,
            revision_enabled: true,
            session_id: "feed".into(),
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut got = Vec::new();
        while got.is_empty() {
            got = handle.take_events();
            if Instant::now() > deadline {
                panic!("feeder emitted no partial");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        capture.set_running_for_test(false);
        assert_eq!(got[0].partial, "今天通付");
        assert_eq!(got[0].model, "script");
        drop(handle);
    }

    #[test]
    fn release_joins_the_feeder_while_a_draft_step_is_in_flight() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{mpsc, Arc};
        let capture = AudioCapture::new();
        capture.set_running_for_test(true);
        let started = Arc::new(AtomicBool::new(false));
        let started_flag = Arc::clone(&started);
        let stream = RollingStream::with_decoder(
            StreamConfig::default(),
            "script",
            move |_pcm, _s, _e, _p, cancel| {
                if started_flag
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
                {
                    let deadline = Instant::now() + Duration::from_secs(8);
                    while !cancel.load(Ordering::SeqCst) {
                        if Instant::now() > deadline {
                            return String::new();
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                String::new()
            },
        );
        let handle = spawn_rolling(RollingLaunch {
            view: capture.view(),
            stream: Box::new(stream),
            prompt: String::new(),
            confirm: 2,
            lookback_ms: 8_000,
            revision_enabled: true,
            session_id: "release".into(),
        });
        let mut tone = vec![0i16; 3_200];
        tone.extend((0..16_000 * 16 / 10).map(|i| {
            let s = (i as f32 * 220.0 * std::f32::consts::TAU / 16_000.0).sin() * 0.3;
            (s * 32767.0) as i16
        }));
        capture.inject_16k_for_test(&tone);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !started.load(Ordering::SeqCst) {
            if Instant::now() > deadline {
                panic!("feeder did not start a draft step");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        capture.inject_16k_for_test(&tone);
        std::thread::sleep(Duration::from_millis(40));
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            drop(handle);
            let _ = tx.send(());
        });
        rx.recv_timeout(Duration::from_secs(2)).unwrap_or_else(|_| {
            panic!("release hung while a draft step was in flight and the queue was full");
        });
        capture.set_running_for_test(false);
    }

    fn search_at(root: &Path) -> ModelSearch {
        ModelSearch {
            env_dir: Some(root.to_path_buf()),
            settings_dir: None,
            platform_dir: root.join("platform"),
            xdg_dir: root.join("xdg"),
        }
    }

    fn write_model(root: &Path, id: &str, file: &str, bytes: &[u8]) -> PathBuf {
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(file);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn draft_pick_prefers_a_real_whisper_base_file() {
        let root = std::env::temp_dir().join(format!("sv-draft-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let draft = write_model(&root, "whisper-base", "ggml-base.bin", b"lmgg-draft-header");
        write_model(&root, "whisper-tiny", "ggml-tiny.bin", b"dummy-ggml");
        let search = search_at(&root);
        assert!(looks_like_whisper_model(&draft));
        let pick = pick_draft_model("whisper-base", "whisper-tiny", &search).unwrap();
        assert_eq!(pick.path, draft);
        assert!(!pick.used_main);
        assert!(pick.path.ends_with("whisper-base/ggml-base.bin"));

        std::fs::write(&draft, b"dummy-ggml").unwrap();
        assert!(pick_draft_model("whisper-base", "whisper-tiny", &search).is_none());

        let main = write_model(&root, "whisper-tiny", "ggml-tiny.bin", b"lmgg-main-header");
        let pick = pick_draft_model("whisper-base", "whisper-tiny", &search).unwrap();
        assert!(pick.used_main);
        assert_eq!(pick.path, main);
        let _ = std::fs::remove_dir_all(&root);
    }
}
