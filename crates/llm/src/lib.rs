//! Text LLM backends for polish, translate, and ask.
//!
//! Prompts live in `/prompts` and are authored by this project (clean-room).
//! Compatible with OpenAI `/v1/chat/completions` and Ollama.
//! Polish is opt-in: callers invoke [`OpenAiCompatibleBackend::polish`] only when the user enables it.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use smartvoice_kb::EntityCard;
use thiserror::Error;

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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolishRequest {
    /// Transcript after local high-confidence rewrite.
    pub transcript: String,
    /// Mid-tier cards, at most 5.
    pub entity_cards: Vec<EntityCard>,
    pub system_prompt: String,
    pub extra_context: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolishResponse {
    pub text: String,
    pub model: String,
}

#[derive(Debug, Clone)]
pub struct OpenAiCompatibleBackend {
    pub base_url: String,
    pub model: String,
    pub timeout: Duration,
}

impl Default for OpenAiCompatibleBackend {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:11434/v1".into(),
            model: "qwen2.5:3b".into(),
            timeout: Duration::from_secs(3),
        }
    }
}

impl OpenAiCompatibleBackend {
    pub fn chat_url(&self) -> String {
        format!("{}/chat/completions", self.base_url.trim_end_matches('/'))
    }

    /// OpenAI-compatible chat completion. Errors (timeout, connection, bad JSON) are returned
    /// so the engine can paste the already-rewritten transcript.
    pub fn polish(&self, req: &PolishRequest) -> Result<PolishResponse, LlmError> {
        let user = match &req.extra_context {
            Some(ctx) if !ctx.trim().is_empty() => {
                format!("{}\n\n[周围文本]\n{}", req.transcript, ctx.trim())
            }
            _ => req.transcript.clone(),
        };
        let body = serde_json::json!({
            "model": self.model,
            "temperature": 0.2,
            "messages": [
                {"role": "system", "content": req.system_prompt},
                {"role": "user", "content": user}
            ]
        });
        let agent = ureq::AgentBuilder::new().timeout(self.timeout).build();
        let response = agent
            .post(&self.chat_url())
            .set("Content-Type", "application/json")
            .send_string(&body.to_string())
            .map_err(|e| LlmError::Request(e.to_string()))?;
        let text = response
            .into_string()
            .map_err(|e| LlmError::Request(e.to_string()))?;
        let value: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| LlmError::Request(e.to_string()))?;
        let content = value["choices"][0]["message"]["content"]
            .as_str()
            .ok_or_else(|| LlmError::Request("missing choices[0].message.content".into()))?
            .trim()
            .to_string();
        let model = value["model"]
            .as_str()
            .unwrap_or(self.model.as_str())
            .to_string();
        Ok(PolishResponse {
            text: content,
            model,
        })
    }
}

impl LlmBackend for OpenAiCompatibleBackend {
    fn complete(&self, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        // Offline echo. The engine calls `polish` only when LLM settings are enabled.
        Ok(LlmResponse {
            text: req.transcript.clone(),
            model: self.model.clone(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".into(),
            content: content.into(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".into(),
            content: content.into(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".into(),
            content: content.into(),
        }
    }
}

/// True when the endpoint is not a loopback address, so `never_cloud` cards must stay local.
pub fn llm_is_cloud(base_url: &str) -> bool {
    let u = base_url.trim().to_ascii_lowercase();
    if u.is_empty() {
        return false;
    }
    !(u.contains("127.0.0.1") || u.contains("localhost") || u.contains("[::1]"))
}

pub fn polish_system(prompt_block: &str) -> String {
    append_prompt_block(builtin_prompt(LlmMode::Polish), prompt_block)
}

pub fn translate_system(target_language: &str, prompt_block: &str) -> String {
    let base = builtin_prompt(LlmMode::Translate).trim();
    let target = target_language.trim();
    let with_lang = if target.is_empty() {
        base.to_string()
    } else {
        format!("{base}\n\n目标语言：{target}")
    };
    append_prompt_block(&with_lang, prompt_block)
}

pub fn ask_system(is_rewrite: bool, prompt_block: &str) -> String {
    let base = builtin_prompt(LlmMode::Ask).trim();
    let mode_hint = if is_rewrite {
        "当前模式：改写选区。只输出可直接替换原文的结果，不要解释。"
    } else {
        "当前模式：问答。回答简洁清晰。"
    };
    let combined = format!("{base}\n\n{mode_hint}");
    append_prompt_block(&combined, prompt_block)
}

fn append_prompt_block(base: &str, prompt_block: &str) -> String {
    let mut s = base.trim().to_string();
    if !prompt_block.trim().is_empty() {
        s.push_str("\n\n");
        s.push_str(prompt_block.trim());
    }
    s
}

/// Strip matching outer quotes added by a small LLM when the source text was not quoted.
fn strip_spurious_outer_quotes<'a>(before: &str, after: &'a str) -> &'a str {
    let b = before.trim();
    let a = after.trim();
    for (open, close) in [('"', '"'), ('“', '”'), ('「', '」')] {
        if a.starts_with(open)
            && a.ends_with(close)
            && !(b.starts_with(open) && b.ends_with(close))
        {
            let inner = &a[open.len_utf8()..a.len() - close.len_utf8()];
            if !inner.trim().is_empty() {
                return inner.trim();
            }
        }
    }
    a
}

/// Drop polish output that leaks a card description or invents a new proper noun.
/// On failure the caller keeps `before` (the locally rewritten transcript).
pub fn validate_polish(before: &str, after: &str, cards: &[EntityCard]) -> String {
    let after = strip_spurious_outer_quotes(before, after);
    if after.is_empty() {
        return before.to_string();
    }
    let before_len = before.chars().count();
    let after_len = after.chars().count();
    if after_len > before_len.saturating_mul(2).saturating_add(32) {
        return before.to_string();
    }
    for card in cards {
        let desc = card.description.trim();
        if desc.chars().count() >= 6 && after.contains(desc) && !before.contains(desc) {
            return before.to_string();
        }
    }
    if invented_proper_noun(before, after, cards) {
        return before.to_string();
    }
    after.to_string()
}

fn invented_proper_noun(before: &str, after: &str, cards: &[EntityCard]) -> bool {
    let before_l = before.to_lowercase();
    let mut token = String::new();
    for ch in after.chars() {
        if ch.is_ascii_alphanumeric() {
            token.push(ch);
            continue;
        }
        if bad_token(&token, &before_l, cards) {
            return true;
        }
        token.clear();
    }
    bad_token(&token, &before_l, cards)
}

fn bad_token(token: &str, before_l: &str, cards: &[EntityCard]) -> bool {
    if token.len() < 3 {
        return false;
    }
    let Some(first) = token.chars().next() else {
        return false;
    };
    if !first.is_ascii_uppercase() {
        return false;
    }
    let lower = token.to_lowercase();
    if before_l.contains(&lower) {
        return false;
    }
    for card in cards {
        if card.name.to_lowercase().contains(&lower) {
            return false;
        }
        for alias in &card.aliases {
            if alias.surface.to_lowercase().contains(&lower) {
                return false;
            }
        }
    }
    true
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
        assert!(!OpenAiCompatibleBackend::default().base_url.is_empty());
    }

    #[test]
    fn validate_rejects_description_leak_and_new_names() {
        let card = smartvoice_kb::EntityCard {
            description: "半导体封测公司总部".into(),
            ..smartvoice_kb::EntityCard::new("tf", "通富微电")
        };
        let before = "明天和通富微电开会";
        let leaked = "明天和通富微电开会。半导体封测公司总部。";
        assert_eq!(
            validate_polish(before, leaked, std::slice::from_ref(&card)),
            before
        );
        let invented = "明天和通富微电开会 AcmeCorp";
        assert_eq!(
            validate_polish(before, invented, std::slice::from_ref(&card)),
            before
        );
        let ok = "明天和通富微电开会。";
        assert_eq!(validate_polish(before, ok, std::slice::from_ref(&card)), ok);
    }

    #[test]
    fn cloud_detection_treats_ollama_as_local() {
        assert!(!llm_is_cloud("http://127.0.0.1:11434/v1"));
        assert!(!llm_is_cloud("http://localhost:11434/v1"));
        assert!(llm_is_cloud("https://api.openai.com/v1"));
    }

    #[test]
    fn polish_failure_is_an_error() {
        let llm = OpenAiCompatibleBackend {
            base_url: "http://127.0.0.1:1/v1".into(),
            model: "qwen2.5:3b".into(),
            timeout: Duration::from_millis(200),
        };
        let err = llm
            .polish(&PolishRequest {
                transcript: "你好".into(),
                entity_cards: vec![],
                system_prompt: "只输出文本".into(),
                extra_context: None,
            })
            .unwrap_err();
        assert!(matches!(err, LlmError::Request(_)));
    }

    #[test]
    fn polish_prompt_covers_self_correction_and_lists() {
        let sys = polish_system("[参考词条]\n- 通富微电");
        assert!(sys.contains("口误"));
        assert!(sys.contains("分点列表"));
        assert!(sys.contains("参考词条"));
        assert!(translate_system("English", "").contains("目标语言：English"));
        assert!(ask_system(true, "").contains("改写选区"));
        assert!(ask_system(false, "").contains("问答"));
    }

    #[test]
    fn validate_accepts_self_correction_lists_and_strips_spurious_quotes() {
        let before = "明天下午两点不对三点半和通富微电开会";
        let corrected = "“明天下午三点半和通富微电开会。”";
        assert_eq!(
            validate_polish(before, corrected, &[]),
            "明天下午三点半和通富微电开会。"
        );

        let before_list = "有三个问题第一延迟太高第二底噪误触发第三缺少备份";
        let structured = "有三个问题：\n1. 延迟太高\n2. 底噪误触发\n3. 缺少备份";
        assert_eq!(validate_polish(before_list, structured, &[]), structured);
    }
}
