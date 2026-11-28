//! Speech recognition backends.
//!
//! Default path (LOCAL_PLAN): whisper.cpp via whisper-rs.
//! Optional path: omni model via a local OpenAI-compatible server.

mod download;
mod layout;
mod manifest;
pub mod sherpa;
mod whisper;

pub use download::{
    check_existing, clear_partial_downloads, default_models_dir, describe_model, ensure_model,
    file_present, list_custom_models, list_partial_downloads, model_path,
    platform_cache_models_dir, pull_model, resolve_model, status_for, xdg_cache_models_dir,
    DownloadTick, ModelSearch, ModelSource, ModelStatus,
};
pub use layout::{
    remove_installed, CustomKind, CustomModel, ModelHit, PartialDownload, SGLANG_OMNI_DIRECT_NOTE,
};
pub use manifest::{
    catalog_default_device, catalog_specs, default_model_id, display_name_of, find_model,
    is_directory_model, listed_asr_models, model_dir_name, model_service, resolve_model_device,
    ModelSpec, MANIFEST_TOML,
};
pub use whisper::{
    abandon_gpu_permit, decode_timing, looks_like_whisper_model, reset_decode_timing, DecodeTiming,
    WhisperCppBackend,
};

/// Default whisper language when settings omit a value.
pub const DEFAULT_LANGUAGE: &str = "zh";
/// Biases whisper toward Simplified Chinese when `language=zh`.
pub const ZH_INITIAL_PROMPT: &str = "以下是简体中文的句子。";

/// `None` / empty → `zh`. `"auto"` → `None` (whisper auto-detect).
pub fn resolve_language_hint(language: Option<&str>) -> Option<String> {
    match language.map(str::trim).filter(|s| !s.is_empty()) {
        None => Some(DEFAULT_LANGUAGE.into()),
        Some("auto") => None,
        Some(lang) => Some(lang.to_ascii_lowercase()),
    }
}

pub fn resolve_initial_prompt(language: Option<&str>) -> Option<String> {
    match resolve_language_hint(language).as_deref() {
        Some("zh") | Some("zh-cn") | Some("chinese") => Some(ZH_INITIAL_PROMPT.into()),
        _ => None,
    }
}

/// Whisper initial-prompt budget. whisper.cpp keeps about `n_text_ctx / 2` tokens (224).
pub const INITIAL_PROMPT_TOKEN_BUDGET: usize = 224;

/// `zh` keeps `以下是简体中文的句子。` and appends the hotword suffix.
/// Other languages use the suffix alone. The result is truncated to the token budget.
///
/// `prompt_suffix` is a string (not `kb::HotwordSet`) so this crate does not depend on `smartvoice-kb`.
pub fn build_initial_prompt(language: Option<&str>, prompt_suffix: &str) -> Option<String> {
    let suffix = prompt_suffix.trim();
    let base = resolve_initial_prompt(language);
    match (base, suffix.is_empty()) {
        (None, true) => None,
        (Some(prefix), true) => Some(prefix),
        (None, false) => Some(fit_prompt("", suffix)),
        (Some(prefix), false) => Some(fit_prompt(&prefix, suffix)),
    }
}

/// Join `initial_prompt` with any hotwords not already present, then fit the token budget.
pub fn compose_whisper_prompt(req: &AsrRequest) -> String {
    let mut prompt = req.initial_prompt.clone().unwrap_or_default();
    let missing: Vec<&str> = req
        .hotwords
        .iter()
        .map(String::as_str)
        .filter(|w| !w.is_empty() && !prompt.contains(w))
        .collect();
    if !missing.is_empty() {
        if !prompt.is_empty() && !prompt.ends_with('\n') {
            prompt.push('\n');
        }
        if prompt.contains("以下可能出现的名词：") {
            if !prompt.ends_with('、') && !prompt.ends_with('：') {
                prompt.push('、');
            }
            prompt.push_str(&missing.join("、"));
        } else {
            prompt.push_str("以下可能出现的名词：");
            prompt.push_str(&missing.join("、"));
        }
    }
    fit_prompt_owned(prompt)
}

fn fit_prompt(prefix: &str, suffix: &str) -> String {
    let head = if suffix.starts_with("以下可能出现的名词：") {
        "以下可能出现的名词："
    } else {
        ""
    };
    let names_src = suffix
        .strip_prefix("以下可能出现的名词：")
        .unwrap_or(suffix);
    if head.is_empty() {
        return fit_prompt_owned(join_prompt(prefix, suffix));
    }
    let names: Vec<&str> = names_src.split('、').filter(|s| !s.is_empty()).collect();
    let mut keep = names.len();
    while keep > 0 {
        let body = format!("{head}{}", names[..keep].join("、"));
        let full = join_prompt(prefix, &body);
        if estimate_tokens(&full) <= INITIAL_PROMPT_TOKEN_BUDGET {
            return full;
        }
        keep -= 1;
    }
    if prefix.is_empty() {
        String::new()
    } else {
        prefix.to_string()
    }
}

fn fit_prompt_owned(prompt: String) -> String {
    if estimate_tokens(&prompt) <= INITIAL_PROMPT_TOKEN_BUDGET {
        return prompt;
    }
    let mut out = String::new();
    for ch in prompt.chars() {
        out.push(ch);
        if estimate_tokens(&out) > INITIAL_PROMPT_TOKEN_BUDGET {
            out.pop();
            break;
        }
    }
    out
}

fn join_prompt(prefix: &str, suffix: &str) -> String {
    if prefix.is_empty() {
        suffix.to_string()
    } else if suffix.is_empty() {
        prefix.to_string()
    } else {
        format!("{prefix}\n{suffix}")
    }
}

/// Rough whisper-token estimate: one token per CJK char, one per four ASCII chars.
pub fn estimate_tokens(s: &str) -> usize {
    let mut ascii = 0usize;
    let mut tokens = 0usize;
    for ch in s.chars() {
        if ch.is_ascii() {
            ascii += 1;
            if ascii == 4 {
                tokens += 1;
                ascii = 0;
            }
        } else {
            if ascii > 0 {
                tokens += 1;
                ascii = 0;
            }
            tokens += 1;
        }
    }
    if ascii > 0 {
        tokens += 1;
    }
    tokens
}

use serde::{Deserialize, Serialize};
use smartvoice_audio::AudioChunk;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AsrError {
    #[error("backend not configured")]
    NotConfigured,
    #[error("model missing: {0}")]
    ModelMissing(String),
    #[error("hash mismatch for {0}: expected {1}, got {2}")]
    HashMismatch(String, String, String),
    #[error("download failed: {0}")]
    Download(String),
    /// The caller asked to stop. The partial file is left in place; resuming
    /// a transfer is not implemented.
    #[error("download paused")]
    Paused,
    #[error("inference failed: {0}")]
    Inference(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AsrBackendKind {
    WhisperCpp,
    SenseVoice,
    /// Local OpenAI-compatible / realtime server (MiniCPM-o, vLLM-Omni, llama-server).
    OmniServer,
    Scripted,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AsrRequest {
    pub language_hint: Option<String>,
    /// Hotwords from the knowledge base (phase-1 updates).
    pub hotwords: Vec<String>,
    pub initial_prompt: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptSegment {
    pub text: String,
    pub stable: bool,
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Transcript {
    pub text: String,
    pub detected_language: Option<String>,
    pub segments: Vec<TranscriptSegment>,
}

pub trait AsrBackend: Send + Sync {
    fn kind(&self) -> AsrBackendKind;
    fn transcribe(&self, audio: &AudioChunk, req: &AsrRequest) -> Result<Transcript, AsrError>;
    /// Streaming hook (M5). Default: no-op.
    fn feed_stable_hotwords(&self, _hotwords: &[String]) {}
}

/// Returns a fixed transcript. Used in unit tests (no model).
#[derive(Debug, Clone)]
pub struct ScriptedBackend {
    pub text: String,
}

impl AsrBackend for ScriptedBackend {
    fn kind(&self) -> AsrBackendKind {
        AsrBackendKind::Scripted
    }

    fn transcribe(&self, _audio: &AudioChunk, _req: &AsrRequest) -> Result<Transcript, AsrError> {
        Ok(Transcript {
            text: self.text.clone(),
            detected_language: Some("en".into()),
            segments: vec![],
        })
    }
}

#[derive(Debug, Default)]
pub struct SenseVoiceBackend;

impl AsrBackend for SenseVoiceBackend {
    fn kind(&self) -> AsrBackendKind {
        AsrBackendKind::SenseVoice
    }

    fn transcribe(&self, _audio: &AudioChunk, _req: &AsrRequest) -> Result<Transcript, AsrError> {
        Err(AsrError::NotConfigured)
    }
}

#[derive(Debug, Clone)]
pub struct OmniServerBackend {
    pub base_url: String,
}

impl Default for OmniServerBackend {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:8000/v1".into(),
        }
    }
}

impl AsrBackend for OmniServerBackend {
    fn kind(&self) -> AsrBackendKind {
        AsrBackendKind::OmniServer
    }

    fn transcribe(&self, _audio: &AudioChunk, _req: &AsrRequest) -> Result<Transcript, AsrError> {
        Err(AsrError::NotConfigured)
    }
}

/// Pick a backend from settings. Default is an unconfigured whisper handle.
pub fn default_backend() -> Box<dyn AsrBackend> {
    Box::new(WhisperCppBackend::unconfigured())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripted_returns_text() {
        let asr = ScriptedBackend {
            text: "hello".into(),
        };
        let t = asr
            .transcribe(&AudioChunk::empty(), &AsrRequest::default())
            .unwrap();
        assert_eq!(t.text, "hello");
    }

    #[test]
    fn unconfigured_whisper_errors() {
        let asr = WhisperCppBackend::unconfigured();
        let err = asr
            .transcribe(&AudioChunk::empty(), &AsrRequest::default())
            .unwrap_err();
        assert!(matches!(
            err,
            AsrError::NotConfigured | AsrError::ModelMissing(_)
        ));
    }

    #[test]
    fn manifest_lists_default_base() {
        assert_eq!(default_model_id(), "whisper-base");
        let ids: Vec<_> = listed_asr_models().into_iter().map(|m| m.id).collect();
        assert!(ids.contains(&"whisper-tiny".into()));
        assert!(ids.contains(&"whisper-base".into()));
        assert!(ids.contains(&"whisper-small".into()));
    }

    #[test]
    fn language_defaults_to_zh_not_auto() {
        assert_eq!(resolve_language_hint(None).as_deref(), Some("zh"));
        assert_eq!(resolve_language_hint(Some("")).as_deref(), Some("zh"));
        assert_eq!(resolve_language_hint(Some("auto")), None);
        assert_eq!(resolve_language_hint(Some("en")).as_deref(), Some("en"));
        assert_eq!(
            resolve_initial_prompt(None).as_deref(),
            Some(ZH_INITIAL_PROMPT)
        );
        assert!(resolve_initial_prompt(Some("en")).is_none());
        assert!(resolve_initial_prompt(Some("auto")).is_none());
    }

    #[test]
    fn zh_prompt_keeps_bias_sentence_and_hotwords() {
        let prompt =
            build_initial_prompt(Some("zh"), "以下可能出现的名词：通富微电、PilotDeck").unwrap();
        assert!(prompt.starts_with(ZH_INITIAL_PROMPT));
        assert!(prompt.contains("通富微电"));
        assert!(prompt.contains("PilotDeck"));
        assert!(estimate_tokens(&prompt) <= INITIAL_PROMPT_TOKEN_BUDGET);
    }

    #[test]
    fn hotword_list_respects_token_budget() {
        let names = (0..80)
            .map(|i| format!("专有名词{i:02}"))
            .collect::<Vec<_>>()
            .join("、");
        let suffix = format!("以下可能出现的名词：{names}");
        let prompt = build_initial_prompt(Some("zh"), &suffix).unwrap();
        assert!(prompt.starts_with(ZH_INITIAL_PROMPT));
        assert!(estimate_tokens(&prompt) <= INITIAL_PROMPT_TOKEN_BUDGET);
        assert!(!prompt.contains("专有名词79"));
    }

    #[test]
    fn compose_does_not_duplicate_hotwords_already_in_prompt() {
        let prompt = build_initial_prompt(Some("zh"), "以下可能出现的名词：通富微电").unwrap();
        let req = AsrRequest {
            language_hint: Some("zh".into()),
            hotwords: vec!["通富微电".into()],
            initial_prompt: Some(prompt.clone()),
        };
        assert_eq!(compose_whisper_prompt(&req), prompt);
    }
}
