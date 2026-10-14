//! Integration: transcribe the bundled espeak fixture with whisper.cpp.
//!
//! Skipped unless a ggml model is available. CI sets
//! `SMARTVOICE_WHISPER_MODEL` and `SMARTVOICE_REQUIRE_WHISPER=1`.

use std::path::PathBuf;

use smartvoice_asr::{AsrBackend, AsrRequest, WhisperCppBackend};
use smartvoice_audio::load_wav;

fn model_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SMARTVOICE_WHISPER_MODEL") {
        let path = PathBuf::from(p);
        if path.exists() {
            return Some(path);
        }
    }
    let dir = smartvoice_asr::default_models_dir();
    for name in ["ggml-tiny.bin", "ggml-base.bin"] {
        let p = dir.join(name);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

#[test]
fn transcribe_hello_smartvoice_wav() {
    let model = match model_path() {
        Some(p) => p,
        None if std::env::var("SMARTVOICE_REQUIRE_WHISPER").is_ok() => {
            panic!("SMARTVOICE_WHISPER_MODEL is required in CI");
        }
        None => {
            eprintln!("skip transcribe_hello_smartvoice_wav: no ggml model on disk");
            return;
        }
    };

    let wav =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../eval/fixtures/hello_smartvoice.wav");
    assert!(wav.exists(), "missing fixture {wav:?}");

    let chunk = load_wav(&wav).expect("load wav");
    assert!(chunk.duration_ms() > 500, "fixture too short");

    let asr = WhisperCppBackend::open(&model).expect("open model");
    let transcript = asr
        .transcribe(
            &chunk,
            &AsrRequest {
                language_hint: Some("en".into()),
                hotwords: vec![],
                initial_prompt: None,
            },
        )
        .expect("transcribe");

    let lower = transcript.text.to_lowercase();
    assert!(
        lower.contains("hello") || lower.contains("smart") || lower.contains("voice"),
        "unexpected transcript from {}: {:?}",
        model.display(),
        transcript.text
    );
}
