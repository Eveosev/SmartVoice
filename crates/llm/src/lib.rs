//! Text LLM backends for polish, translate, and ask.
//!
//! Prompts live in `/prompts` and are authored by this project (clean-room).
//! Compatible with OpenAI `/v1/chat/completions` and Ollama.

mod polish;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use polish::{
    compose_system_prompt, list_models, parse_model_ids, polish_chat, test_connection,
    validate_polish, PolishCall, PolishMode, PolishText, PolishValidation,
};

#[derive(Debug, Error)]
pub enum LlmError {
    #[error("backend not configured")]
    NotConfigured,
    #[error("request failed: {0}")]
    Request(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LlmMode {
    Polish,
    Translate,
    Ask,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmRequest {
    pub mode: LlmMode,
    pub transcript: String,
    pub system_prompt: String,
    /// Compact entity cards injected after retrieval (M2).
    pub entity_cards: Vec<String>,
    pub target_language: Option<String>,
    /// Optional selected text / surrounding context (Ask / polish).
    pub extra_context: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmResponse {
    pub text: String,
    pub model: String,
}

pub trait LlmBackend: Send + Sync {
    fn complete(&self, req: &LlmRequest) -> Result<LlmResponse, LlmError>;
}

#[derive(Debug, Clone)]
pub struct OpenAiCompatibleBackend {
    pub base_url: String,
    pub model: String,
}

impl Default for OpenAiCompatibleBackend {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:11434/v1".into(),
            model: "qwen2.5:3b".into(),
        }
    }
}

impl LlmBackend for OpenAiCompatibleBackend {
    fn complete(&self, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        // Placeholder: echo transcript so the pipeline can be wired in tests.
        Ok(LlmResponse {
            text: req.transcript.clone(),
            model: self.model.clone(),
        })
    }
}

#[derive(Debug, Clone)]
pub struct OllamaBackend {
    pub host: String,
    pub model: String,
}

impl Default for OllamaBackend {
    fn default() -> Self {
        Self {
            host: "http://127.0.0.1:11434".into(),
            model: "qwen2.5:3b".into(),
        }
    }
}

impl LlmBackend for OllamaBackend {
    fn complete(&self, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        Ok(LlmResponse {
            text: req.transcript.clone(),
            model: self.model.clone(),
        })
    }
}

/// Load a prompt template from the repo `prompts/` directory when present.
pub fn builtin_prompt(mode: LlmMode) -> &'static str {
    match mode {
        LlmMode::Polish => include_str!("../../../prompts/polish.md"),
        LlmMode::Translate => include_str!("../../../prompts/translate.md"),
        LlmMode::Ask => include_str!("../../../prompts/ask.md"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openai_compat_echoes_transcript() {
        let llm = OpenAiCompatibleBackend::default();
        let out = llm
            .complete(&LlmRequest {
                mode: LlmMode::Polish,
                transcript: "hello".into(),
                system_prompt: builtin_prompt(LlmMode::Polish).into(),
                entity_cards: vec![],
                target_language: None,
                extra_context: None,
            })
            .unwrap();
        assert_eq!(out.text, "hello");
        assert!(!builtin_prompt(LlmMode::Polish).is_empty());
    }
}
