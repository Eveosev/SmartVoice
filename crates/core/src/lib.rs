//! Pipeline facade used by the Tauri shell.
//!
//! hold hotkey → capture 16 kHz PCM → ASR (+ hotwords) → KB two-phase
//! retrieval → LLM polish/translate/ask → inject text.

use smartvoice_asr::{AsrBackend, AsrRequest, Transcript, WhisperCppBackend};
use smartvoice_audio::{AudioCapture, AudioChunk};
use smartvoice_hotkey::HotkeyWatcher;
use smartvoice_inject::{default_injector, Injector};
use smartvoice_kb::{Matcher, RetrievalPipeline};
use smartvoice_llm::{LlmBackend, LlmMode, LlmRequest, OpenAiCompatibleBackend};
use thiserror::Error;

pub use smartvoice_hotkey::HotkeyAction;

pub const APP_NAME: &str = "SmartVoice";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("audio: {0}")]
    Audio(#[from] smartvoice_audio::AudioError),
    #[error("asr: {0}")]
    Asr(#[from] smartvoice_asr::AsrError),
    #[error("llm: {0}")]
    Llm(#[from] smartvoice_llm::LlmError),
    #[error("inject: {0}")]
    Inject(#[from] smartvoice_inject::InjectError),
}

pub struct Session {
    pub capture: AudioCapture,
    pub hotkeys: HotkeyWatcher,
    asr: Box<dyn AsrBackend>,
    llm: Box<dyn LlmBackend>,
    retrieval: RetrievalPipeline,
    inject: Box<dyn Injector>,
}

impl Session {
    pub fn new() -> Self {
        Self {
            capture: AudioCapture::new(),
            hotkeys: HotkeyWatcher::new(),
            asr: Box::new(WhisperCppBackend),
            llm: Box::new(OpenAiCompatibleBackend::default()),
            retrieval: RetrievalPipeline::new(Matcher::new(vec![])),
            inject: default_injector(),
        }
    }

    pub fn begin_dictation(&mut self) -> Result<(), CoreError> {
        self.capture.start()?;
        Ok(())
    }

    pub fn finish_dictation(&mut self, action: HotkeyAction) -> Result<String, CoreError> {
        let audio: AudioChunk = self.capture.stop()?;
        let hotwords = self.retrieval.on_stable_fragment("");
        let transcript: Transcript = self.asr.transcribe(
            &audio,
            &AsrRequest {
                language_hint: None,
                hotwords,
                initial_prompt: None,
            },
        )?;
        let kb = self.retrieval.finalize(&transcript.text);
        let mode = match action {
            HotkeyAction::Dictation => LlmMode::Polish,
            HotkeyAction::Translation => LlmMode::Translate,
            HotkeyAction::Ask => LlmMode::Ask,
        };
        let polished = self.llm.complete(&LlmRequest {
            mode,
            transcript: transcript.text,
            system_prompt: smartvoice_llm::builtin_prompt(mode).to_string(),
            entity_cards: if kb.prompt_block.is_empty() {
                vec![]
            } else {
                vec![kb.prompt_block]
            },
            target_language: None,
            extra_context: None,
        })?;
        self.inject.insert_text(&polished.text)?;
        Ok(polished.text)
    }
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictation_pipeline_returns_empty_placeholder() {
        let mut s = Session::new();
        s.begin_dictation().unwrap();
        let text = s.finish_dictation(HotkeyAction::Dictation).unwrap();
        assert!(text.is_empty());
    }
}
