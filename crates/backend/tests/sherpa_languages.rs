//! Run against installed public weights with SMARTVOICE_TEST_MANDARIN_WAV set to
//! FunASR's runtime/funasr_api/asr_example.wav. No microphone or paste is used.
use smartvoice_asr::{
    file_present, find_model,
    sherpa::{NEMOTRON, SENSEVOICE},
    AsrRequest, ModelSearch,
};
use smartvoice_audio::load_wav;
use smartvoice_backend::{
    BackendKind, BackendManager, BackendProfile, FallbackPolicy, Role, StreamConfig,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

fn check(model: &str, language: &str, wav: &Path, expected: &str) {
    let search = ModelSearch::from_env(None);
    let manager = Arc::new(BackendManager::from_settings("whisper-base", false, "", ""));
    let profile = BackendProfile {
        asr_kind: BackendKind::SherpaOnnx,
        asr_model: model.into(),
        asr_endpoint: String::new(),
        asr_remote_model: String::new(),
        asr_api_key: None,
        allow_cloud_audio_upload: false,
        fallback_policy: FallbackPolicy::Never,
        fallback_model: "whisper-base".into(),
        pending_max_items: 1,
        pending_dir: std::env::temp_dir().join("sv-sherpa-acceptance"),
        llm_enabled: false,
        llm_kind: BackendKind::Ollama,
        llm_endpoint: String::new(),
        llm_model: String::new(),
        llm_api_key: None,
        llm_timeout: Duration::from_secs(1),
        llm_temperature: 0.,
        fallback_backend: None,
    };
    manager.apply_profile(&profile, &search).unwrap();
    manager.prepare(Role::Asr, &search).unwrap();
    let audio = load_wav(wav).unwrap();
    let request = AsrRequest {
        language_hint: Some(language.into()),
        ..Default::default()
    };
    let mut stream = manager
        .open_native_stream(StreamConfig {
            language: Some(language.into()),
            ..Default::default()
        })
        .unwrap();
    stream.set_speech(true);
    let mut partials = Vec::new();
    for (i, pcm) in audio.pcm.chunks(4480).enumerate() {
        stream.push_pcm(pcm, i as u64 * 280).unwrap();
        // SenseVoice windows decode on a background worker while capture continues.
        if model == SENSEVOICE {
            std::thread::sleep(Duration::from_millis(280));
        }
        if let Some(h) = stream.poll_hyp().unwrap() {
            assert!(!h.is_final);
            partials.push(h.text);
        }
    }
    eprintln!("{model} {language} partials: {partials:?}");
    assert!(
        partials.len() >= 2,
        "expected intermediate text before release"
    );
    let reference = if language == "yue" {
        "企鹅"
    } else {
        "大家"
    };
    assert!(partials.iter().any(|text| text.contains(reference)));
    drop(stream);
    let job = manager.local_capture_job().unwrap();
    let out = job
        .execute(&audio, &request, model, &search, &mut |_, _| {})
        .unwrap();
    job.finish_backend();
    eprintln!("{model} [{language}]: {}", out.text);
    assert_eq!(out.text, expected);
    assert_eq!(
        manager.statuses(Some(Role::Asr))[0].backend_id,
        format!("sherpa_onnx:{model}")
    );
}
fn mandarin() -> PathBuf {
    std::env::var_os("SMARTVOICE_TEST_MANDARIN_WAV")
        .expect("set the path to FunASR asr_example.wav")
        .into()
}
#[test]
#[ignore = "requires installed SenseVoice weights and Mandarin fixture"]
fn sensevoice_mandarin() {
    check(
        SENSEVOICE,
        "zh",
        &mandarin(),
        "欢迎大家来体验达摩院推出的语音识别模型",
    );
}
#[test]
#[ignore = "requires installed SenseVoice weights and bundled Cantonese fixture"]
fn sensevoice_cantonese() {
    let root = file_present(
        &find_model(SENSEVOICE).unwrap(),
        &ModelSearch::from_env(None),
    )
    .unwrap()
    .0;
    check(
        SENSEVOICE,
        "yue",
        &root.join("test_wavs/yue-0.wav"),
        "两只小企鹅都有嘢食",
    );
}
#[test]
#[ignore = "requires installed Nemotron weights and Mandarin fixture"]
fn nemotron_mandarin_stream_and_final() {
    check(
        NEMOTRON,
        "zh",
        &mandarin(),
        "欢迎大家来体验达摩院推出的语音识别模型",
    );
}
