//! Integration: transcribe the bundled espeak fixture with whisper.cpp.
//!
//! Skipped unless a ggml model is available. CI sets
//! `SMARTVOICE_WHISPER_MODEL` and `SMARTVOICE_REQUIRE_WHISPER=1`.

use std::path::PathBuf;
use std::time::Instant;

use smartvoice_asr::{AsrBackend, AsrRequest, WhisperCppBackend};
use smartvoice_audio::{load_wav, AudioChunk};

/// whisper.cpp uses a process-wide CPU pool. These tests take turns so a
/// neighbour's 8 s decode cannot trip the slot timeout.
fn exclusive() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|err| err.into_inner())
}

fn model_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SMARTVOICE_WHISPER_MODEL") {
        let path = PathBuf::from(p);
        if path.exists() {
            return Some(path);
        }
    }
    for id in ["whisper-tiny", "whisper-base"] {
        if let Some(spec) = smartvoice_asr::listed_asr_models()
            .into_iter()
            .find(|m| m.id == id)
        {
            if let Some((path, _)) =
                smartvoice_asr::resolve_model(&spec, &smartvoice_asr::ModelSearch::from_env(None))
            {
                return Some(path);
            }
        }
    }
    None
}

fn require_model(test_name: &str) -> Option<PathBuf> {
    match model_path() {
        Some(path) => Some(path),
        None if std::env::var("SMARTVOICE_REQUIRE_WHISPER").is_ok() => {
            panic!("SMARTVOICE_WHISPER_MODEL is required in CI");
        }
        None => {
            eprintln!("skip {test_name}: no ggml model on disk");
            None
        }
    }
}

fn english_request() -> AsrRequest {
    AsrRequest {
        language_hint: Some("en".into()),
        hotwords: vec![],
        initial_prompt: None,
    }
}

#[test]
fn transcribe_hello_smartvoice_wav() {
    let _turn = exclusive();
    let Some(model) = require_model("transcribe_hello_smartvoice_wav") else {
        return;
    };

    let wav =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../eval/fixtures/hello_smartvoice.wav");
    assert!(wav.exists(), "missing fixture {wav:?}");

    let chunk = load_wav(&wav).expect("load wav");
    assert!(chunk.duration_ms() > 500, "fixture too short");

    let asr = WhisperCppBackend::open(&model).expect("open model");
    let started = Instant::now();
    let transcript = asr
        .transcribe(&chunk, &english_request())
        .expect("transcribe");
    let first_ms = started.elapsed().as_millis();
    assert_eq!(asr.context_loads(), 1);
    assert!(!asr.last_reused_context());
    assert_eq!(asr.resident_states(), 2);
    assert!((1..=4).contains(&asr.draft_threads()));

    let started = Instant::now();
    let again = asr
        .transcribe(&chunk, &english_request())
        .expect("second transcribe");
    let second_ms = started.elapsed().as_millis();
    assert_eq!(asr.context_loads(), 1, "second call rebuilt the context");
    assert!(asr.last_reused_context());
    eprintln!("MEASURE whisper_first_ms={first_ms} whisper_second_ms={second_ms}");

    let lower = transcript.text.to_lowercase();
    assert!(
        lower.contains("hello") || lower.contains("smart") || lower.contains("voice"),
        "unexpected transcript from {}: {:?}",
        model.display(),
        transcript.text
    );
    let again_lower = again.text.to_lowercase();
    assert!(
        again_lower.contains("hello")
            || again_lower.contains("smart")
            || again_lower.contains("voice"),
        "unexpected second transcript: {:?}",
        again.text
    );
}

#[test]
fn warmup_then_transcribe_loads_the_context_once() {
    let _turn = exclusive();
    let Some(model) = require_model("warmup_then_transcribe_loads_the_context_once") else {
        return;
    };
    let wav =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../eval/fixtures/hello_smartvoice.wav");
    let chunk = load_wav(&wav).expect("load wav");
    let asr = WhisperCppBackend::open(&model).expect("open model");
    asr.warmup().expect("warmup");
    assert!(asr.warmed());
    assert_eq!(asr.context_loads(), 1);
    assert_eq!(asr.resident_states(), 2);
    assert!((1..=4).contains(&asr.draft_threads()));
    asr.transcribe(&chunk, &english_request())
        .expect("transcribe after warmup");
    assert_eq!(asr.context_loads(), 1);
    assert!(asr.last_reused_context());
}

#[test]
fn model_change_reloads_only_after_the_session_ends() {
    let _turn = exclusive();
    let Some(model) = require_model("model_change_reloads_only_after_the_session_ends") else {
        return;
    };
    let copy = std::env::temp_dir().join(format!(
        "smartvoice-whisper-copy-{}-{}.bin",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::copy(&model, &copy).expect("copy model");
    let asr = WhisperCppBackend::open(&model).expect("open model");
    asr.activate(&model, false).expect("first load");
    assert_eq!(asr.context_loads(), 1);
    asr.hold_session();
    asr.activate(&copy, false).expect("defer");
    assert_eq!(asr.context_loads(), 1);
    assert_eq!(asr.loaded_path().as_deref(), Some(model.as_path()));
    asr.release_session();
    asr.activate(&copy, false).expect("reload");
    assert_eq!(asr.context_loads(), 2);
    assert_eq!(asr.loaded_path().as_deref(), Some(copy.as_path()));
    let _ = std::fs::remove_file(&copy);
}

#[test]
fn draft_step_reports_latency_on_a_1200ms_window() {
    let _turn = exclusive();
    let Some(model) = require_model("draft_step_reports_latency_on_a_1200ms_window") else {
        return;
    };
    let asr = WhisperCppBackend::open(&model).expect("open model");
    asr.activate(&model, false).expect("load");
    let samples = 16_000 * 12 / 10;
    let pcm: Vec<i16> = (0..samples)
        .map(|i| {
            let s = (i as f32 * 220.0 * std::f32::consts::TAU / 16_000.0).sin();
            (s * 8_000.0) as i16
        })
        .collect();
    let chunk = AudioChunk {
        sample_rate_hz: 16_000,
        channels: 1,
        pcm,
    };
    let started = Instant::now();
    let draft = asr
        .transcribe_draft(&chunk, &english_request())
        .expect("draft");
    let step_ms = started.elapsed().as_millis();
    let started = Instant::now();
    let _again = asr
        .transcribe_draft(&chunk, &english_request())
        .expect("second draft");
    let second_ms = started.elapsed().as_millis();
    let rtf = step_ms as f64 / 1_200.0;
    eprintln!("DRAFT_STEP_MS={step_ms}");
    eprintln!("DRAFT_SECOND_MS={second_ms}");
    eprintln!("DRAFT_RTF={rtf:.3}");
    eprintln!("DRAFT_TEXT={}", draft.text);
    assert_eq!(asr.context_loads(), 1);
    assert!(asr.resident_states() >= 2);
    assert!(step_ms < 30_000, "draft step too slow: {step_ms}ms");
}

#[test]
fn baseline_final_waits_while_a_draft_holds_the_slot() {
    let _turn = exclusive();
    let Some(model) = require_model("baseline_final_waits_while_a_draft_holds_the_slot") else {
        return;
    };
    let asr = std::sync::Arc::new(WhisperCppBackend::open(&model).expect("open"));
    asr.activate(&model, false).expect("load");
    let draft_pcm = sine_ms(1_200);
    let final_pcm = sine_ms(2_000);
    let asr_draft = std::sync::Arc::clone(&asr);
    let entered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let entered_flag = std::sync::Arc::clone(&entered);
    let worker = std::thread::spawn(move || {
        entered_flag.store(true, std::sync::atomic::Ordering::SeqCst);
        asr_draft
            .transcribe_draft(&draft_pcm, &english_request())
            .expect("draft")
    });
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    while !entered.load(std::sync::atomic::Ordering::SeqCst) {
        if Instant::now() > deadline {
            panic!("draft thread did not start");
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    std::thread::sleep(std::time::Duration::from_millis(30));
    let started = Instant::now();
    let transcript = asr
        .transcribe(&final_pcm, &english_request())
        .expect("final");
    let waited_ms = started.elapsed().as_millis();
    let _ = worker.join().expect("draft thread");
    let alone = Instant::now();
    asr.transcribe(&final_pcm, &english_request())
        .expect("final alone");
    let alone_ms = alone.elapsed().as_millis();
    eprintln!("BASELINE_FINAL_WHILE_DRAFT_MS={waited_ms}");
    eprintln!("BASELINE_FINAL_ALONE_MS={alone_ms}");
    eprintln!("BASELINE_FINAL_TEXT={}", transcript.text);
    assert!(waited_ms < 60_000, "final never returned: {waited_ms}ms");
}

#[test]
fn cancel_unblocks_an_in_flight_draft() {
    let _turn = exclusive();
    let Some(model) = require_model("cancel_unblocks_an_in_flight_draft") else {
        return;
    };
    let asr = std::sync::Arc::new(WhisperCppBackend::open(&model).expect("open"));
    asr.activate(&model, false).expect("load");
    let draft_pcm = sine_ms(8_000);
    let asr_draft = std::sync::Arc::clone(&asr);
    let entered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let entered_flag = std::sync::Arc::clone(&entered);
    let worker = std::thread::spawn(move || {
        entered_flag.store(true, std::sync::atomic::Ordering::SeqCst);
        asr_draft.transcribe_draft(&draft_pcm, &english_request())
    });
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    while !entered.load(std::sync::atomic::Ordering::SeqCst) {
        if Instant::now() > deadline {
            panic!("draft thread did not start");
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    std::thread::sleep(std::time::Duration::from_millis(40));
    let started = Instant::now();
    asr.request_cancel();
    let result = worker.join().expect("draft thread");
    let abort_ms = started.elapsed().as_millis();
    eprintln!("ABORT_DRAFT_MS={abort_ms}");
    eprintln!("ABORT_DRAFT_RESULT={result:?}");
    assert!(
        abort_ms < 3_000,
        "cancel did not unblock the in-flight draft: {abort_ms}ms"
    );
    asr.clear_cancel();
}

#[test]
fn freeing_one_context_does_not_stall_the_other() {
    let _turn = exclusive();
    let Some(model) = require_model("freeing_one_context_does_not_stall_the_other") else {
        return;
    };
    let keep = WhisperCppBackend::open(&model).expect("open keep");
    let drop_me = WhisperCppBackend::open(&model).expect("open drop");
    keep.activate(&model, false).expect("load keep");
    drop_me.activate(&model, false).expect("load drop");
    let silence = AudioChunk {
        sample_rate_hz: 16_000,
        channels: 1,
        pcm: vec![0; 8_000],
    };
    let (go_tx, go_rx) = std::sync::mpsc::channel();
    let freer = std::thread::spawn(move || {
        go_rx.recv().expect("go");
        drop_me.unload_context();
    });
    let started = Instant::now();
    let decode = std::thread::spawn(move || keep.transcribe(&silence, &english_request()));
    std::thread::sleep(std::time::Duration::from_millis(30));
    go_tx.send(()).expect("send");
    let result = decode.join().expect("decode thread");
    freer.join().expect("free thread");
    let elapsed = started.elapsed();
    assert!(result.is_ok(), "final did not return: {result:?}");
    assert!(
        elapsed < std::time::Duration::from_secs(20),
        "overlapped free stalled the decode: {elapsed:?}"
    );
}

fn sine_ms(ms: usize) -> AudioChunk {
    let samples = 16 * ms;
    let pcm: Vec<i16> = (0..samples)
        .map(|i| {
            let s = (i as f32 * 220.0 * std::f32::consts::TAU / 16_000.0).sin();
            (s * 8_000.0) as i16
        })
        .collect();
    AudioChunk {
        sample_rate_hz: 16_000,
        channels: 1,
        pcm,
    }
}
