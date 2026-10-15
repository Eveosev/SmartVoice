use std::path::{Path, PathBuf};

use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

use crate::tokens::align_token_confidences;
use crate::{
    is_special_token, AsrBackend, AsrBackendKind, AsrError, AsrRequest, Transcript,
    TranscriptSegment,
};
use smartvoice_audio::AudioChunk;

/// whisper.cpp backend. The ggml file is loaded on first transcribe.
pub struct WhisperCppBackend {
    model_path: Option<PathBuf>,
}

impl Default for WhisperCppBackend {
    fn default() -> Self {
        Self::unconfigured()
    }
}

impl WhisperCppBackend {
    pub fn unconfigured() -> Self {
        Self { model_path: None }
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self, AsrError> {
        let path = path.as_ref().to_path_buf();
        if !path.exists() {
            return Err(AsrError::ModelMissing(path.display().to_string()));
        }
        Ok(Self {
            model_path: Some(path),
        })
    }

    fn run(&self, audio: &AudioChunk, req: &AsrRequest) -> Result<Transcript, AsrError> {
        let path = self.model_path.as_ref().ok_or(AsrError::NotConfigured)?;
        if audio.pcm.is_empty() {
            return Ok(Transcript::default());
        }
        let path_str = path
            .to_str()
            .ok_or_else(|| AsrError::Inference("model path is not utf-8".into()))?;
        let ctx = WhisperContext::new_with_params(path_str, WhisperContextParameters::default())
            .map_err(|e| AsrError::Inference(e.to_string()))?;
        let mut state = ctx
            .create_state()
            .map_err(|e| AsrError::Inference(e.to_string()))?;
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        params.set_translate(false);
        let threads = std::thread::available_parallelism()
            .map(|n| n.get() as i32)
            .unwrap_or(4)
            .clamp(1, 8);
        params.set_n_threads(threads);
        match req.language_hint.as_deref() {
            Some(lang) if !lang.is_empty() && lang != "auto" => {
                params.set_language(Some(lang));
            }
            _ => {
                params.set_language(Some("auto"));
            }
        }
        let mut prompt = req.initial_prompt.clone().unwrap_or_default();
        if !req.hotwords.is_empty() {
            if !prompt.is_empty() {
                prompt.push(' ');
            }
            prompt.push_str(&req.hotwords.join(" "));
        }
        if !prompt.is_empty() {
            params.set_initial_prompt(&prompt);
        }

        let mut float = vec![0.0f32; audio.pcm.len()];
        whisper_rs::convert_integer_to_float_audio(&audio.pcm, &mut float)
            .map_err(|e| AsrError::Inference(e.to_string()))?;
        state
            .full(params, &float)
            .map_err(|e| AsrError::Inference(e.to_string()))?;

        let mut segments = Vec::new();
        let mut text = String::new();
        let mut raw_tokens = Vec::new();
        for segment in state.as_iter() {
            let n = segment.n_tokens();
            for i in 0..n {
                if let Some(token) = segment.get_token(i) {
                    let piece = token
                        .to_str_lossy()
                        .map(|s| s.into_owned())
                        .unwrap_or_default();
                    if is_special_token(&piece) {
                        continue;
                    }
                    raw_tokens.push((piece, token.token_probability()));
                }
            }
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
        let tokens = align_token_confidences(&text, &raw_tokens);
        Ok(Transcript {
            text,
            detected_language: req.language_hint.clone(),
            segments,
            tokens,
        })
    }
}

impl AsrBackend for WhisperCppBackend {
    fn kind(&self) -> AsrBackendKind {
        AsrBackendKind::WhisperCpp
    }

    fn transcribe(&self, audio: &AudioChunk, req: &AsrRequest) -> Result<Transcript, AsrError> {
        self.run(audio, req)
    }
}
