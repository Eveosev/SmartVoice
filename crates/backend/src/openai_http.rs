//! One OpenAI-compatible client for the local sidecar, a LAN server, and cloud.
//!
//! ASR is `POST /v1/audio/transcriptions`. Polish is `POST /v1/chat/completions`.
//! Health is `GET /health`, falling back to `GET /v1/models` when that route is
//! missing. A fresh ready probe is reused for [`HEALTH_TTL`] (5s).

use std::time::{Duration, Instant};

use crate::error::{
    auth_info, connect_info, describe, redact_secrets, BackendErrorInfo, ErrorCode,
};
use crate::health::HEALTH_TTL;
use crate::types::{BackendState, TestReport, TestStep};

#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub endpoint: String,
    pub model: String,
    pub api_key: Option<String>,
    pub timeout: Duration,
    pub temperature: f32,
    pub name: String,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            endpoint: "http://127.0.0.1:11434/v1".into(),
            model: "qwen3:1.7b-q4_K_M".into(),
            api_key: None,
            timeout: Duration::from_secs(3),
            temperature: 0.2,
            name: "Ollama".into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct EndpointUrls {
    pub display: String,
    pub health: String,
    pub models: String,
    pub transcriptions: String,
    pub chat: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthProbe {
    pub ok: bool,
    pub via: &'static str,
    pub state: BackendState,
    pub models: Vec<String>,
    pub model_present: bool,
    pub rtt_ms: u64,
    pub error: Option<BackendErrorInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transcription {
    pub text: String,
    pub language: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatCompletion {
    pub text: String,
    pub model: String,
}

#[derive(Debug)]
pub struct ClientError {
    pub info: BackendErrorInfo,
}

#[derive(Debug, Clone)]
pub struct OpenAiCompatClient {
    config: ClientConfig,
    urls: EndpointUrls,
}

#[derive(Debug, Clone)]
pub struct ProbeCache {
    ttl: Duration,
    slot: Option<(Instant, HealthProbe)>,
}

impl ProbeCache {
    pub fn new(ttl: Duration) -> Self {
        Self { ttl, slot: None }
    }

    pub fn fresh_ready(&self, now: Instant) -> Option<&HealthProbe> {
        match &self.slot {
            Some((at, probe))
                if probe.ok
                    && probe.state == BackendState::Ready
                    && now.saturating_duration_since(*at) < self.ttl =>
            {
                Some(probe)
            }
            _ => None,
        }
    }

    pub fn put(&mut self, now: Instant, probe: HealthProbe) {
        self.slot = Some((now, probe));
    }
}

impl Default for ProbeCache {
    fn default() -> Self {
        Self::new(HEALTH_TTL)
    }
}

impl OpenAiCompatClient {
    pub fn new(config: ClientConfig) -> Result<Self, BackendErrorInfo> {
        let urls = resolve_endpoint(&config.endpoint)?;
        Ok(Self { config, urls })
    }

    pub fn endpoint(&self) -> &str {
        &self.urls.display
    }

    pub fn model(&self) -> &str {
        &self.config.model
    }

    pub fn name(&self) -> &str {
        &self.config.name
    }

    pub fn with_model(mut self, model: &str) -> Self {
        self.config.model = model.to_string();
        self
    }

    pub fn health_timeout(&self, timeout: Duration) -> HealthProbe {
        let started = Instant::now();
        match self.request(timeout, "GET", &self.urls.health, None) {
            Ok((200, body)) => {
                if let Some(probe) = interpret_health(&body, &self.config) {
                    return finish_probe(probe, started);
                }
                self.models_probe(started, timeout)
            }
            Ok((status, _)) if status == 404 || status == 405 || status == 501 => {
                self.models_probe(started, timeout)
            }
            Ok((status, body)) if status == 401 || status == 403 => self.fail_probe(
                started,
                "health",
                auth_info(&self.config.name, status),
                &body,
            ),
            Ok((status, body)) => self.fail_probe(
                started,
                "health",
                describe(
                    ErrorCode::BadResponse,
                    "",
                    &self.scrub(&format!("HTTP {status} {body}")),
                ),
                &body,
            ),
            Err(err) => self.transport_probe(started, err),
        }
    }

    pub fn transcribe_pcm(
        &self,
        pcm: &[i16],
        sample_rate: u32,
        language: &str,
        prompt: Option<&str>,
        hotwords: &[String],
    ) -> Result<Transcription, ClientError> {
        let wav = pcm_to_wav(pcm, sample_rate);
        let mut fields = vec![
            ("model", self.config.model.clone()),
            ("response_format", "verbose_json".into()),
        ];
        if !language.is_empty() && language != "auto" {
            fields.push(("language", language.to_string()));
        }
        if let Some(prompt) = prompt.filter(|value| !value.is_empty()) {
            fields.push(("prompt", prompt.to_string()));
        }
        if !hotwords.is_empty() {
            fields.push(("hotwords", hotwords.join(",")));
        }
        let (content_type, body) = multipart(&fields, &wav);
        let (_status, text) = self
            .request(
                self.config.timeout,
                "POST",
                &self.urls.transcriptions,
                Some((&content_type, body)),
            )
            .map_err(|err| ClientError {
                info: self.transport_info(err),
            })
            .and_then(|(status, text)| self.expect_ok(status, text))?;
        let value: serde_json::Value = serde_json::from_str(&text).map_err(|err| ClientError {
            info: describe(ErrorCode::BadResponse, "", &self.scrub(&err.to_string())),
        })?;
        let transcript = value["text"].as_str().unwrap_or("").trim().to_string();
        if transcript.is_empty() && value.get("text").is_none() {
            return Err(ClientError {
                info: describe(ErrorCode::BadResponse, "", "missing text"),
            });
        }
        Ok(Transcription {
            text: transcript,
            language: value["language"].as_str().map(str::to_string),
        })
    }

    pub fn chat(&self, system: &str, user: &str) -> Result<ChatCompletion, ClientError> {
        let messages = [
            smartvoice_llm::ChatMessage::system(system),
            smartvoice_llm::ChatMessage::user(user),
        ];
        self.chat_messages(&messages)
    }

    pub fn chat_messages(
        &self,
        messages: &[smartvoice_llm::ChatMessage],
    ) -> Result<ChatCompletion, ClientError> {
        let body = serde_json::json!({
            "model": self.config.model,
            "temperature": self.config.temperature,
            "messages": messages,
        });
        let payload = body.to_string().into_bytes();
        let (status, text) = self
            .request(
                self.config.timeout,
                "POST",
                &self.urls.chat,
                Some(("application/json", payload)),
            )
            .map_err(|err| ClientError {
                info: self.transport_info(err),
            })
            .and_then(|(status, text)| self.expect_ok(status, text))?;
        let _ = status;
        let value: serde_json::Value = serde_json::from_str(&text).map_err(|err| ClientError {
            info: describe(ErrorCode::BadResponse, "", &self.scrub(&err.to_string())),
        })?;
        let content = value["choices"][0]["message"]["content"]
            .as_str()
            .ok_or_else(|| ClientError {
                info: describe(
                    ErrorCode::BadResponse,
                    "",
                    "missing choices[0].message.content",
                ),
            })?
            .trim()
            .to_string();
        let model = value["model"]
            .as_str()
            .unwrap_or(self.config.model.as_str())
            .to_string();
        Ok(ChatCompletion {
            text: content,
            model,
        })
    }

    pub fn test_asr(&self, timeout: Duration) -> TestReport {
        let probe = self.health_timeout(timeout);
        let mut steps = vec![
            TestStep {
                name: "连通".into(),
                ok: probe.error.as_ref().map(|err| err.code) != Some(ErrorCode::Connect)
                    && probe.error.as_ref().map(|err| err.code) != Some(ErrorCode::Tls)
                    && probe.error.as_ref().map(|err| err.code) != Some(ErrorCode::Auth)
                    && (probe.ok || probe.error.is_some()),
                detail: probe
                    .error
                    .as_ref()
                    .map(|err| err.message_zh.clone())
                    .unwrap_or_else(|| format!("经由 {}", probe.via)),
            },
            TestStep {
                name: "模型存在".into(),
                ok: probe.ok && probe.model_present,
                detail: if probe.model_present {
                    self.config.model.clone()
                } else {
                    probe
                        .error
                        .as_ref()
                        .map(|err| err.message_zh.clone())
                        .unwrap_or_else(|| "未执行".into())
                },
            },
        ];
        if !probe.ok {
            steps.push(TestStep {
                name: "静音转写".into(),
                ok: false,
                detail: "未执行".into(),
            });
            return TestReport {
                ok: false,
                steps,
                rtt_ms: probe.rtt_ms,
                error: probe.error,
            };
        }
        let silence = vec![0i16; sample_rate_one_second()];
        match self.transcribe_pcm(&silence, 16_000, "zh", None, &[]) {
            Ok(text) => {
                steps.push(TestStep {
                    name: "静音转写".into(),
                    ok: true,
                    detail: if text.text.is_empty() {
                        "空文本".into()
                    } else {
                        text.text
                    },
                });
                TestReport {
                    ok: true,
                    steps,
                    rtt_ms: probe.rtt_ms,
                    error: None,
                }
            }
            Err(err) => {
                steps.push(TestStep {
                    name: "静音转写".into(),
                    ok: false,
                    detail: err.info.message_zh.clone(),
                });
                TestReport {
                    ok: false,
                    steps,
                    rtt_ms: probe.rtt_ms,
                    error: Some(err.info),
                }
            }
        }
    }

    pub fn test_llm(&self, timeout: Duration) -> TestReport {
        let probe = self.health_timeout(timeout);
        let steps = vec![
            TestStep {
                name: "连通".into(),
                ok: probe.ok || probe.via == "models",
                detail: probe
                    .error
                    .as_ref()
                    .map(|err| err.message_zh.clone())
                    .unwrap_or_else(|| format!("经由 {}", probe.via)),
            },
            TestStep {
                name: "模型存在".into(),
                ok: probe.ok && probe.model_present,
                detail: if probe.model_present {
                    self.config.model.clone()
                } else {
                    "未找到模型".into()
                },
            },
        ];
        TestReport {
            ok: probe.ok && probe.model_present,
            steps,
            rtt_ms: probe.rtt_ms,
            error: if probe.ok && probe.model_present {
                None
            } else {
                probe.error.or_else(|| {
                    Some(describe(
                        ErrorCode::ModelUnavailable,
                        &self.config.model,
                        &self.urls.display,
                    ))
                })
            },
        }
    }

    fn models_probe(&self, started: Instant, timeout: Duration) -> HealthProbe {
        match self.request(timeout, "GET", &self.urls.models, None) {
            Ok((200, body)) => match parse_model_ids(&body) {
                Ok(models) => {
                    let present = model_present(&models, &self.config.model);
                    if present || self.config.model.trim().is_empty() {
                        finish_probe(
                            HealthProbe {
                                ok: true,
                                via: "models",
                                state: BackendState::Ready,
                                model_present: present || self.config.model.trim().is_empty(),
                                models,
                                rtt_ms: 0,
                                error: None,
                            },
                            started,
                        )
                    } else {
                        self.fail_probe(
                            started,
                            "models",
                            describe(
                                ErrorCode::ModelUnavailable,
                                &self.config.model,
                                &self.urls.display,
                            ),
                            &body,
                        )
                    }
                }
                Err(detail) => self.fail_probe(
                    started,
                    "models",
                    describe(ErrorCode::BadResponse, "", &self.scrub(&detail)),
                    &body,
                ),
            },
            Ok((status, body)) if status == 401 || status == 403 => self.fail_probe(
                started,
                "models",
                auth_info(&self.config.name, status),
                &body,
            ),
            Ok((429, body)) => self.fail_probe(
                started,
                "models",
                describe(ErrorCode::RateLimit, "", &self.scrub(&body)),
                &body,
            ),
            Ok((status, body)) => self.fail_probe(
                started,
                "models",
                describe(
                    ErrorCode::BadResponse,
                    "",
                    &self.scrub(&format!("HTTP {status}")),
                ),
                &body,
            ),
            Err(err) => self.transport_probe(started, err),
        }
    }

    fn transport_probe(&self, started: Instant, err: TransportClass) -> HealthProbe {
        let info = self.transport_info(err);
        HealthProbe {
            ok: false,
            via: "health",
            state: BackendState::Unavailable,
            models: Vec::new(),
            model_present: false,
            rtt_ms: elapsed_ms(started),
            error: Some(info),
        }
    }

    fn transport_info(&self, err: TransportClass) -> BackendErrorInfo {
        match err {
            TransportClass::Tls(detail) => describe(ErrorCode::Tls, "", &self.scrub(&detail)),
            TransportClass::Timeout => describe(ErrorCode::Timeout, "", &self.urls.display),
            TransportClass::Connect(detail) => {
                connect_info(&self.config.name, &self.urls.display, &self.scrub(&detail))
            }
            TransportClass::Bad(detail) => {
                describe(ErrorCode::BadResponse, "", &self.scrub(&detail))
            }
        }
    }

    fn fail_probe(
        &self,
        started: Instant,
        via: &'static str,
        mut info: BackendErrorInfo,
        body: &str,
    ) -> HealthProbe {
        info.detail = self.scrub(&format!("{body} {}", info.detail));
        HealthProbe {
            ok: false,
            via,
            state: BackendState::Unavailable,
            models: Vec::new(),
            model_present: false,
            rtt_ms: elapsed_ms(started),
            error: Some(info),
        }
    }

    fn expect_ok(&self, status: u16, text: String) -> Result<(u16, String), ClientError> {
        if status == 401 || status == 403 {
            return Err(ClientError {
                info: auth_info(&self.config.name, status),
            });
        }
        if status == 429 {
            return Err(ClientError {
                info: describe(ErrorCode::RateLimit, "", &self.scrub(&text)),
            });
        }
        if !(200..300).contains(&status) {
            return Err(ClientError {
                info: connect_info(
                    &self.config.name,
                    &self.urls.display,
                    &self.scrub(&format!("HTTP {status}")),
                ),
            });
        }
        Ok((status, text))
    }

    fn request(
        &self,
        timeout: Duration,
        method: &str,
        url: &str,
        body: Option<(&str, Vec<u8>)>,
    ) -> Result<(u16, String), TransportClass> {
        let agent = ureq::AgentBuilder::new().timeout(timeout).build();
        let mut req = match method {
            "GET" => agent.get(url),
            "POST" => agent.post(url),
            other => {
                return Err(TransportClass::Bad(format!("bad method {other}")));
            }
        };
        if let Some(key) = self.config.api_key.as_deref().filter(|key| !key.is_empty()) {
            req = req.set("Authorization", &format!("Bearer {key}"));
        }
        let response = if let Some((content_type, bytes)) = body {
            req.set("Content-Type", content_type).send_bytes(&bytes)
        } else if method == "POST" {
            req.send_bytes(&[])
        } else {
            req.call()
        };
        match response {
            Ok(response) => {
                let status = response.status();
                let text = response.into_string().unwrap_or_default();
                Ok((status, self.scrub(&text)))
            }
            Err(ureq::Error::Status(status, response)) => {
                let text = self.scrub(&response.into_string().unwrap_or_default());
                Ok((status, text))
            }
            Err(ureq::Error::Transport(err)) => Err(classify_transport(&err)),
        }
    }

    fn scrub(&self, text: &str) -> String {
        let mut cleaned = redact_secrets(text);
        if let Some(key) = self.config.api_key.as_deref().filter(|key| key.len() >= 4) {
            cleaned = cleaned.replace(key, "•••");
        }
        cleaned
    }
}

pub fn cached_health(
    cache: &mut ProbeCache,
    client: &OpenAiCompatClient,
    now: Instant,
    timeout: Duration,
    force: bool,
) -> HealthProbe {
    if !force {
        if let Some(hit) = cache.fresh_ready(now) {
            return hit.clone();
        }
    }
    let probe = client.health_timeout(timeout);
    cache.put(now, probe.clone());
    probe
}

pub fn resolve_endpoint(raw: &str) -> Result<EndpointUrls, BackendErrorInfo> {
    let trimmed = raw.trim().trim_end_matches('/');
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err(describe(
            ErrorCode::Connect,
            "",
            "endpoint must start with http:// or https://",
        ));
    }
    let (origin, base_v1) = if let Some(origin) = trimmed.strip_suffix("/v1") {
        (
            origin.trim_end_matches('/').to_string(),
            trimmed.to_string(),
        )
    } else {
        (trimmed.to_string(), format!("{trimmed}/v1"))
    };
    Ok(EndpointUrls {
        health: format!("{origin}/health"),
        models: format!("{base_v1}/models"),
        transcriptions: format!("{base_v1}/audio/transcriptions"),
        chat: format!("{base_v1}/chat/completions"),
        display: trimmed.to_string(),
    })
}

fn interpret_health(body: &str, config: &ClientConfig) -> Option<HealthProbe> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    if let Some(status) = value.get("status").and_then(|item| item.as_str()) {
        if value.get("state").is_none() {
            return interpret_sglang_health(&value, status, config);
        }
    }
    let state = value.get("state").and_then(|item| item.as_str())?;
    let mapped = match state {
        "ready" => BackendState::Ready,
        "loading" => BackendState::Loading,
        "error" => BackendState::Unavailable,
        _ => return None,
    };
    let model = value
        .get("model")
        .and_then(|item| item.as_str())
        .unwrap_or("");
    let present = config.model.trim().is_empty() || model.is_empty() || model == config.model;
    let error = if mapped == BackendState::Unavailable {
        let reason = value
            .get("error")
            .and_then(|item| item.as_str())
            .unwrap_or("error");
        Some(connect_info(&config.name, &config.endpoint, reason))
    } else if !present {
        Some(describe(
            ErrorCode::ModelUnavailable,
            &config.model,
            &config.endpoint,
        ))
    } else {
        None
    };
    Some(HealthProbe {
        ok: mapped == BackendState::Ready && error.is_none(),
        via: "health",
        state: if error.is_some() {
            BackendState::Unavailable
        } else {
            mapped
        },
        models: if model.is_empty() {
            Vec::new()
        } else {
            vec![model.to_string()]
        },
        model_present: present && error.is_none(),
        rtt_ms: 0,
        error,
    })
}

/// Native sglang-omni `/health`: `{"status":"healthy","running":true,...}`.
fn interpret_sglang_health(
    value: &serde_json::Value,
    status: &str,
    config: &ClientConfig,
) -> Option<HealthProbe> {
    match status {
        "healthy" => {
            let running = value
                .get("running")
                .and_then(|item| item.as_bool())
                .unwrap_or(true);
            if !running {
                return Some(HealthProbe {
                    ok: false,
                    via: "health",
                    state: BackendState::Loading,
                    models: Vec::new(),
                    model_present: false,
                    rtt_ms: 0,
                    error: None,
                });
            }
            Some(HealthProbe {
                ok: true,
                via: "health",
                state: BackendState::Ready,
                models: Vec::new(),
                model_present: true,
                rtt_ms: 0,
                error: None,
            })
        }
        "error" | "failed" => {
            let reason = value
                .get("error")
                .and_then(|item| item.as_str())
                .unwrap_or(status);
            Some(HealthProbe {
                ok: false,
                via: "health",
                state: BackendState::Unavailable,
                models: Vec::new(),
                model_present: false,
                rtt_ms: 0,
                error: Some(connect_info(&config.name, &config.endpoint, reason)),
            })
        }
        _ => None,
    }
}

fn parse_model_ids(body: &str) -> Result<Vec<String>, String> {
    let value: serde_json::Value = serde_json::from_str(body).map_err(|err| err.to_string())?;
    let mut ids = Vec::new();
    if let Some(data) = value.get("data").and_then(|item| item.as_array()) {
        for item in data {
            if let Some(id) = item.get("id").and_then(|item| item.as_str()) {
                ids.push(id.to_string());
            }
        }
    }
    if let Some(models) = value.get("models").and_then(|item| item.as_array()) {
        for item in models {
            if let Some(name) = item
                .get("name")
                .or_else(|| item.get("id"))
                .and_then(|item| item.as_str())
            {
                ids.push(name.to_string());
            }
        }
    }
    if ids.is_empty() && !value.is_object() {
        return Err("models payload is not an object".into());
    }
    Ok(ids)
}

fn model_present(models: &[String], wanted: &str) -> bool {
    let wanted = wanted.trim();
    if wanted.is_empty() {
        return true;
    }
    models
        .iter()
        .any(|id| id == wanted || id.starts_with(&format!("{wanted}:")))
}

fn finish_probe(mut probe: HealthProbe, started: Instant) -> HealthProbe {
    probe.rtt_ms = elapsed_ms(started);
    probe
}

fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
}

fn sample_rate_one_second() -> usize {
    16_000
}

#[derive(Debug)]
enum TransportClass {
    Tls(String),
    Timeout,
    Connect(String),
    Bad(String),
}

fn classify_transport(err: &ureq::Transport) -> TransportClass {
    let message = err.to_string();
    let lower = message.to_ascii_lowercase();
    if lower.contains("certificate") || lower.contains("tls") {
        return TransportClass::Tls(message);
    }
    if lower.contains("timed out") || lower.contains("timeout") {
        return TransportClass::Timeout;
    }
    TransportClass::Connect(message)
}

fn pcm_to_wav(pcm: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_len = pcm.len() * 2;
    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate.saturating_mul(2)).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    for sample in pcm {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

fn multipart(fields: &[(&str, String)], wav: &[u8]) -> (String, Vec<u8>) {
    let boundary = "smartvoice-b2";
    let mut body = Vec::new();
    for (key, value) in fields {
        body.extend(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{key}\"\r\n\r\n{value}\r\n"
            )
            .into_bytes(),
        );
    }
    body.extend(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
        )
        .into_bytes(),
    );
    body.extend_from_slice(wav);
    body.extend(format!("\r\n--{boundary}--\r\n").into_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    struct HitServer {
        url: String,
        health_hits: Arc<AtomicU32>,
        models_hits: Arc<AtomicU32>,
        transcribe_hits: Arc<AtomicU32>,
        _join: Option<std::thread::JoinHandle<()>>,
        stop: Arc<std::sync::atomic::AtomicBool>,
    }

    impl Drop for HitServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            let _ = std::net::TcpStream::connect(self.url.trim_start_matches("http://"));
        }
    }

    type MockHandler = dyn Fn(&str, &str, &[u8], &str) -> (u16, String) + Send + Sync;

    fn serve(handler: Arc<MockHandler>) -> HitServer {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let health_hits = Arc::new(AtomicU32::new(0));
        let models_hits = Arc::new(AtomicU32::new(0));
        let transcribe_hits = Arc::new(AtomicU32::new(0));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let health_c = Arc::clone(&health_hits);
        let models_c = Arc::clone(&models_hits);
        let transcribe_c = Arc::clone(&transcribe_hits);
        let stop_c = Arc::clone(&stop);
        listener.set_nonblocking(true).unwrap();
        let join = std::thread::spawn(move || {
            while !stop_c.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // Darwin may inherit O_NONBLOCK from the listening socket.
                        stream.set_nonblocking(false).unwrap();
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        if let Some(recorded) = read_http(&mut stream) {
                            if recorded.path.ends_with("/health") {
                                health_c.fetch_add(1, Ordering::SeqCst);
                            }
                            if recorded.path.ends_with("/models") {
                                models_c.fetch_add(1, Ordering::SeqCst);
                            }
                            if recorded.path.contains("/audio/transcriptions") {
                                transcribe_c.fetch_add(1, Ordering::SeqCst);
                            }
                            let (status, body) = handler(
                                &recorded.method,
                                &recorded.path,
                                &recorded.body,
                                &recorded.headers,
                            );
                            write_http(&mut stream, status, &body);
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        HitServer {
            url: format!("http://127.0.0.1:{port}/v1"),
            health_hits,
            models_hits,
            transcribe_hits,
            _join: Some(join),
            stop,
        }
    }

    struct Recorded {
        method: String,
        path: String,
        headers: String,
        body: Vec<u8>,
    }

    fn read_http(stream: &mut std::net::TcpStream) -> Option<Recorded> {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let header_end = loop {
            let n = stream.read(&mut tmp).ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
                break pos;
            }
            if buf.len() > 4_000_000 {
                return None;
            }
        };
        let header = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let length = header.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.eq_ignore_ascii_case("content-length") {
                value.trim().parse::<usize>().ok()
            } else {
                None
            }
        });
        let mut body = buf[header_end + 4..].to_vec();
        if let Some(length) = length {
            while body.len() < length {
                let n = stream.read(&mut tmp).ok()?;
                if n == 0 {
                    break;
                }
                body.extend_from_slice(&tmp[..n]);
            }
            body.truncate(length);
        }
        let mut parts = header.lines().next()?.split_whitespace();
        Some(Recorded {
            method: parts.next()?.to_string(),
            path: parts.next()?.to_string(),
            headers: header,
            body,
        })
    }

    fn write_http(stream: &mut std::net::TcpStream, status: u16, body: &str) {
        let reason = match status {
            200 => "OK",
            401 => "Unauthorized",
            404 => "Not Found",
            429 => "Too Many Requests",
            _ => "Error",
        };
        let bytes = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(bytes.as_bytes());
    }

    fn client(url: &str, model: &str, key: Option<&str>) -> OpenAiCompatClient {
        OpenAiCompatClient::new(ClientConfig {
            endpoint: url.into(),
            model: model.into(),
            api_key: key.map(str::to_string),
            timeout: Duration::from_secs(2),
            temperature: 0.2,
            name: "3090 服务器".into(),
        })
        .unwrap()
    }

    #[test]
    fn urls_add_v1_and_keep_an_existing_suffix() {
        let with = resolve_endpoint("http://127.0.0.1:11434/v1").unwrap();
        assert_eq!(with.health, "http://127.0.0.1:11434/health");
        assert_eq!(with.models, "http://127.0.0.1:11434/v1/models");
        assert_eq!(
            with.transcriptions,
            "http://127.0.0.1:11434/v1/audio/transcriptions"
        );
        assert_eq!(with.chat, "http://127.0.0.1:11434/v1/chat/completions");
        let bare = resolve_endpoint("http://10.0.0.8:8000").unwrap();
        assert_eq!(bare.models, "http://10.0.0.8:8000/v1/models");
        assert!(resolve_endpoint("192.168.1.50:30000").is_err());
    }

    #[test]
    fn missing_health_falls_back_to_models_and_a_refused_port_does_not() {
        let server = serve(Arc::new(|method, path, _body, headers| {
            assert!(headers
                .to_ascii_lowercase()
                .contains("authorization: bearer lan-token"));
            if path.ends_with("/health") {
                return (404, "no health".into());
            }
            assert_eq!(method, "GET");
            (
                200,
                r#"{"data":[{"id":"qwen3-asr"},{"id":"qwen2.5:3b"}]}"#.into(),
            )
        }));
        let probe = client(&server.url, "qwen3-asr", Some("lan-token"))
            .health_timeout(Duration::from_secs(2));
        assert!(probe.ok, "{probe:?}");
        assert_eq!(probe.via, "models");
        assert!(probe.model_present);
        assert_eq!(server.health_hits.load(Ordering::SeqCst), 1);
        assert_eq!(server.models_hits.load(Ordering::SeqCst), 1);

        let missing = client(&server.url, "missing-model", Some("lan-token"))
            .health_timeout(Duration::from_secs(2));
        assert!(!missing.ok);
        assert_eq!(missing.error.unwrap().code, ErrorCode::ModelUnavailable);

        let refused = client("http://127.0.0.1:1/v1", "qwen3-asr", Some("lan-token"))
            .health_timeout(Duration::from_millis(400));
        let err = refused.error.unwrap();
        assert_eq!(err.code, ErrorCode::Connect);
        assert!(err.message_zh.contains("127.0.0.1:1"));
        assert!(err.message_zh.contains("3090 服务器"));
    }

    #[test]
    fn auth_failure_does_not_fall_back_and_scrubs_the_key() {
        let server = serve(Arc::new(|_method, path, _body, _headers| {
            if path.ends_with("/health") {
                return (401, "token super-secret-token rejected".into());
            }
            (200, r#"{"data":[{"id":"qwen3-asr"}]}"#.into())
        }));
        let probe = client(&server.url, "qwen3-asr", Some("super-secret-token"))
            .health_timeout(Duration::from_secs(2));
        assert!(!probe.ok);
        assert_eq!(probe.error.as_ref().unwrap().code, ErrorCode::Auth);
        assert_eq!(
            probe.error.as_ref().unwrap().message_zh,
            "API Key 无效或没有权限"
        );
        let rendered = format!("{:?}", probe.error);
        assert!(!rendered.contains("super-secret-token"));
        assert_eq!(server.models_hits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn health_ready_skips_models_and_cache_skips_the_second_probe() {
        let server = serve(Arc::new(|_method, path, _body, _headers| {
            if path.ends_with("/health") {
                return (
                    200,
                    r#"{"state":"ready","model":"qwen3-asr","progress":1}"#.into(),
                );
            }
            (500, "should not be called".into())
        }));
        let http = client(&server.url, "qwen3-asr", None);
        let mut cache = ProbeCache::new(Duration::from_secs(5));
        let now = Instant::now();
        let first = cached_health(&mut cache, &http, now, Duration::from_secs(2), false);
        assert!(first.ok);
        assert_eq!(first.via, "health");
        let second = cached_health(
            &mut cache,
            &http,
            now + Duration::from_secs(1),
            Duration::from_secs(2),
            false,
        );
        assert!(second.ok);
        assert_eq!(server.health_hits.load(Ordering::SeqCst), 1);
        assert_eq!(server.models_hits.load(Ordering::SeqCst), 0);
        let _ = cached_health(
            &mut cache,
            &http,
            now + Duration::from_secs(6),
            Duration::from_secs(2),
            false,
        );
        assert_eq!(server.health_hits.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn transcription_and_chat_use_the_openai_paths() {
        let server = serve(Arc::new(|method, path, body, headers| {
            assert_eq!(method, "POST");
            assert!(headers.contains("Bearer lan-token"));
            let text = String::from_utf8_lossy(body);
            if path.ends_with("/audio/transcriptions") {
                assert!(text.contains("name=\"model\""));
                assert!(text.contains("qwen3-asr"));
                assert!(text.contains("RIFF"));
                assert!(text.contains("verbose_json"));
                assert!(text.contains("通富微电"));
                return (
                    200,
                    r#"{"text":"你好","language":"zh","x_timings":{"decode_ms":12}}"#.into(),
                );
            }
            assert!(path.ends_with("/chat/completions"));
            assert!(text.contains("\"temperature\":0.2"));
            assert!(text.contains("qwen2.5:3b"));
            (
                200,
                r#"{"model":"qwen2.5:3b","choices":[{"message":{"content":"润色后"}}]}"#.into(),
            )
        }));
        let asr = client(&server.url, "qwen3-asr", Some("lan-token"));
        let text = asr
            .transcribe_pcm(
                &[0, 1, -1],
                16_000,
                "zh",
                Some("以下是简体中文。"),
                &["通富微电".into()],
            )
            .unwrap();
        assert_eq!(text.text, "你好");
        assert_eq!(text.language.as_deref(), Some("zh"));
        let llm = client(&server.url, "qwen2.5:3b", Some("lan-token"));
        let chat = llm.chat("只输出文本", "你好").unwrap();
        assert_eq!(chat.text, "润色后");
        assert_eq!(server.transcribe_hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn native_health_loading_is_not_ready() {
        let server = serve(Arc::new(|_method, path, _body, _headers| {
            assert!(path.ends_with("/health"));
            (
                200,
                r#"{"state":"loading","model":"qwen3-asr","progress":0.4}"#.into(),
            )
        }));
        let probe = client(&server.url, "qwen3-asr", None).health_timeout(Duration::from_secs(2));
        assert!(!probe.ok);
        assert_eq!(probe.state, BackendState::Loading);
        assert_eq!(probe.via, "health");
        assert_eq!(server.models_hits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn sglang_omni_healthy_status_is_ready_without_a_state_field() {
        let config = ClientConfig {
            endpoint: "http://127.0.0.1:9/v1".into(),
            model: "Qwen3-ASR-0.6B-hf".into(),
            name: "本机 MLX".into(),
            ..ClientConfig::default()
        };
        let probe = interpret_health(
            r#"{"status":"healthy","running":true,"request_states":{"decode":0}}"#,
            &config,
        )
        .unwrap();
        assert!(probe.ok);
        assert_eq!(probe.via, "health");
        assert_eq!(probe.state, BackendState::Ready);
        let down = interpret_health(r#"{"status":"healthy","running":false}"#, &config).unwrap();
        assert!(!down.ok);
        assert_eq!(down.state, BackendState::Loading);
    }
}
