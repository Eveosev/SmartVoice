//! Integration: transcribe the bundled espeak fixture with whisper.cpp.
//!
//! Skipped unless a ggml model is available. CI sets
//! `SMARTVOICE_WHISPER_MODEL` and `SMARTVOICE_REQUIRE_WHISPER=1`.

use std::path::PathBuf;
use std::time::Instant;

use smartvoice_asr::{AsrBackend, AsrRequest, WhisperCppBackend};
use smartvoice_audio::{load_wav, AudioChunk};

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
