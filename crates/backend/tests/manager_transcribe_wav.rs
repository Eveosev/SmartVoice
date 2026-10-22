//! Exercises model resolution and inference through the production manager.
use smartvoice_asr::{find_model, resolve_model, ModelSearch};
use smartvoice_audio::load_wav;
use smartvoice_backend::BackendManager;
use std::path::PathBuf;
use std::sync::Arc;

#[test]
fn manager_fetches_and_transcribes_legacy_and_pinned_takes() {
    let search = ModelSearch::from_env(None);
    let model = ["whisper-tiny", "whisper-base"]
        .into_iter()
        .find(|id| find_model(id).is_some_and(|spec| resolve_model(&spec, &search).is_some()));
    let Some(model) = model else {
        assert!(
            std::env::var("SMARTVOICE_REQUIRE_WHISPER").is_err(),
            "real whisper model required"
        );
        eprintln!("skip manager integration: no verified model available");
        return;
    };
    let manager = Arc::new(BackendManager::from_settings(model, false, "", ""));
    manager.set_final_device(false);
    let wav =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../eval/fixtures/hello_smartvoice.wav");
    let audio = load_wav(&wav).unwrap();
    let request = smartvoice_asr::AsrRequest {
        language_hint: Some("en".into()),
        hotwords: vec![],
        initial_prompt: None,
    };
    for take in 0..4 {
        manager.set_dictation_live(true);
        manager.fetch_model(model, &search, &mut |_, _| {}).unwrap();
        let transcript = if take < 2 {
            manager.arm_final_budget(std::time::Duration::from_secs(20));
            let result = manager
                .transcribe_capture(&audio, &request, model, &search, &mut |_, _| {})
                .unwrap();
            manager.clear_final_budget();
            manager.set_dictation_live(false);
            result
        } else {
            let job = manager.local_capture_job().unwrap();
            job.arm_final_budget(std::time::Duration::from_secs(20));
            let result = job
                .execute(&audio, &request, model, &search, &mut |_, _| {})
                .unwrap();
            job.finish_backend();
            result
        };
        let text = transcript.text.to_lowercase();
        assert!(
            text.contains("hello") || text.contains("smart") || text.contains("voice"),
            "unexpected transcript: {text}"
        );
        assert_eq!(manager.statuses(None).len(), 2);
    }
}
