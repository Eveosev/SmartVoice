//! OpenAI-compatible polish adapter.
//!
//! Timeout and temperature come from settings (defaults 3s and 0.2, the same
//! values the previous client hardcoded). A failure still returns `LlmError`
//! so dictation keeps the pre-polish text.

use std::time::Duration;

use async_trait::async_trait;
use smartvoice_llm::LlmError;

use crate::error::BackendError;
use crate::openai_http::{ClientConfig, OpenAiCompatClient};
use crate::traits::{BackendHealth, LlmBackend, PrepareOpts};
use crate::types::{BackendId, BackendKind, BackendState, ChatRequest, ChatResult};

pub struct OllamaLlm {
    id: BackendId,
    kind: BackendKind,
    config: ClientConfig,
}

impl OllamaLlm {
    pub fn new(endpoint: &str, model: &str) -> Self {
        Self::with_settings(
            endpoint,
            model,
            Duration::from_secs(3),
            0.2,
            None,
            BackendKind::Ollama,
        )
    }

    pub fn with_settings(
        endpoint: &str,
        model: &str,
        timeout: Duration,
        temperature: f32,
        api_key: Option<String>,
        kind: BackendKind,
    ) -> Self {
        Self {
            id: BackendId::new(kind, model),
            kind,
            config: ClientConfig {
                endpoint: endpoint.to_string(),
                model: model.to_string(),
                api_key,
                timeout,
                temperature,
                name: kind.display_name().to_string(),
            },
        }
    }

    fn client(&self) -> Result<OpenAiCompatClient, BackendError> {
        OpenAiCompatClient::new(self.config.clone()).map_err(BackendError::failed)
    }

    /// `GET /health`, then `GET /v1/models`. Used by explicit prepare / retry, not by dictate.
    pub fn probe_models(endpoint: &str, timeout: Duration) -> Result<(), String> {
        let client = OpenAiCompatClient::new(ClientConfig {
            endpoint: endpoint.to_string(),
            model: String::new(),
            api_key: None,
            timeout,
            temperature: 0.2,
            name: "Ollama".into(),
        })
        .map_err(|err| err.message_zh)?;
        let probe = client.health_timeout(timeout);
        if probe.ok {
            Ok(())
        } else {
            Err(probe
                .error
                .map(|err| err.message_zh)
                .unwrap_or_else(|| "unreachable".into()))
        }
    }
}

#[async_trait]
impl LlmBackend for OllamaLlm {
    fn id(&self) -> &BackendId {
        &self.id
    }

    fn kind(&self) -> BackendKind {
        self.kind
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
        let user = match req.extra_context.as_deref() {
            Some(ctx) if !ctx.trim().is_empty() => {
                format!("{}\n\n[周围文本]\n{}", req.transcript, ctx.trim())
            }
            _ => req.transcript.clone(),
        };
        let response = self
            .client()?
            .chat(&req.system_prompt, &user)
            .map_err(|err| BackendError::Llm(LlmError::Request(err.info.message_zh)))?;
        Ok(ChatResult {
            text: response.text,
            model: response.model,
        })
    }

    async fn unload(&self) -> Result<(), BackendError> {
        Ok(())
    }
}
