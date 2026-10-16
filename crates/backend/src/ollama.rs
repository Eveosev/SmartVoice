//! OpenAI-compatible polish adapter.
//!
//! PR #4 (experimental polish controls) is not merged. This wraps
//! `OpenAiCompatibleBackend` on main: same URL, model, 3s timeout, and
//! `polish()` request body.

use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use smartvoice_llm::{OpenAiCompatibleBackend, PolishRequest};

use crate::error::BackendError;
use crate::traits::{BackendHealth, LlmBackend, PrepareOpts};
use crate::types::{BackendId, BackendKind, BackendState, ChatRequest, ChatResult};

pub struct OllamaLlm {
    id: BackendId,
    inner: Mutex<OpenAiCompatibleBackend>,
}

impl OllamaLlm {
    pub fn new(endpoint: &str, model: &str) -> Self {
        Self {
            id: BackendId::new(BackendKind::Ollama, model),
            inner: Mutex::new(OpenAiCompatibleBackend {
                base_url: endpoint.to_string(),
                model: model.to_string(),
                timeout: Duration::from_secs(3),
            }),
        }
    }

    /// `GET {endpoint}/models`. Used by explicit prepare / retry, not by dictate.
    pub fn probe_models(endpoint: &str, timeout: Duration) -> Result<(), String> {
        let base = endpoint.trim().trim_end_matches('/');
        if base.is_empty() {
            return Err("empty endpoint".into());
        }
        let url = format!("{base}/models");
        let agent = ureq::AgentBuilder::new().timeout(timeout).build();
        agent
            .get(&url)
            .call()
            .map(|_| ())
            .map_err(|err| err.to_string())
    }
}

#[async_trait]
impl LlmBackend for OllamaLlm {
    fn id(&self) -> &BackendId {
        &self.id
    }

    fn kind(&self) -> BackendKind {
        BackendKind::Ollama
    }

    async fn health(&self) -> BackendHealth {
        // Launch must not dial the endpoint. The manager records readiness from
        // actual `polish` calls and from explicit `backend_prepare`.
        let _ = self.kind();
        BackendHealth {
            state: BackendState::Ready,
            progress: None,
            eta_ms: None,
            error: None,
        }
    }

    async fn prepare(&self, opts: PrepareOpts) -> Result<(), BackendError> {
        let _ = opts.reason;
        Ok(())
    }

    async fn chat(&self, req: ChatRequest) -> Result<ChatResult, BackendError> {
        let polish = PolishRequest {
            transcript: req.transcript,
            entity_cards: req.entity_cards,
            system_prompt: req.system_prompt,
            extra_context: req.extra_context,
        };
        let guard = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        let response = guard.polish(&polish)?;
        Ok(ChatResult {
            text: response.text,
            model: response.model,
        })
    }

    async fn unload(&self) -> Result<(), BackendError> {
        Ok(())
    }
}
