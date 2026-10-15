//! Optional polish against an OpenAI-compatible `/v1` endpoint.
//!
//! Network failures never panic; the caller keeps the pre-polish text.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::LlmError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolishMode {
    LightPolish,
    EntitySpelling,
}

impl PolishMode {
    pub fn parse(value: &str) -> Self {
        if value == "entity_spelling" {
            Self::EntitySpelling
        } else {
            Self::LightPolish
        }
    }
}

const ENTITY_ONLY: &str = "\
你是 SmartVoice 的专名校对助手。只把转写里与参考词条读音或写法相近的专名改成规范写法。\
不要润色语气，不要增删句子，不要把词条说明写进正文。没有把握就原样输出。只输出最终文本。";

pub fn compose_system_prompt(mode: PolishMode, polish_md: &str, card_lines: &[String]) -> String {
    let head = match mode {
        PolishMode::EntitySpelling => ENTITY_ONLY,
        PolishMode::LightPolish => polish_md.trim(),
    };
    if card_lines.is_empty() {
        return head.to_string();
    }
    format!(
        "{head}\n\n[参考词条 — 仅用于核对写法，不是用户原话]\n{}\n\n[规则补充]\n1. 若转写中出现与上述词条读音或写法相近的词，统一改为规范写法。\n2. 词条与用户语境明显不符时忽略该词条。\n3. 不要把词条说明写进正文。",
        card_lines.join("\n")
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolishValidation {
    pub accepted: bool,
    pub reason: String,
}

pub fn validate_polish(before: &str, after: &str, descriptions: &[String]) -> PolishValidation {
    let after_trim = after.trim();
    if after_trim.is_empty() {
        return PolishValidation {
            accepted: false,
            reason: "模型输出为空，已回退".into(),
        };
    }
    for description in descriptions {
        let description = description.trim();
        if description.chars().count() >= 8
            && after_trim.contains(description)
            && !before.contains(description)
        {
            return PolishValidation {
                accepted: false,
                reason: "输出包含词条说明，已回退".into(),
            };
        }
    }
    let before_len = before.chars().count().max(1);
    let after_len = after_trim.chars().count();
    if after_len > before_len.saturating_mul(3).saturating_add(32) {
        return PolishValidation {
            accepted: false,
            reason: "输出明显变长，已回退".into(),
        };
    }
    PolishValidation {
        accepted: true,
        reason: "通过".into(),
    }
}

pub fn parse_model_ids(body: &str) -> Result<Vec<String>, LlmError> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|e| LlmError::Request(e.to_string()))?;
    let mut ids = Vec::new();
    if let Some(data) = value.get("data").and_then(|v| v.as_array()) {
        for item in data {
            if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                if !id.is_empty() {
                    ids.push(id.to_string());
                }
            }
        }
    } else if let Some(models) = value.get("models").and_then(|v| v.as_array()) {
        for item in models {
            if let Some(name) = item
                .get("name")
                .or_else(|| item.get("model"))
                .and_then(|v| v.as_str())
            {
                if !name.is_empty() {
                    ids.push(name.to_string());
                }
            }
        }
    }
    Ok(ids)
}

fn clamp_timeout(secs: u64) -> Duration {
    Duration::from_secs(secs.clamp(1, 10))
}

fn agent(timeout_secs: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(clamp_timeout(timeout_secs))
        .build()
}

fn truncate(err: String) -> String {
    err.chars().take(240).collect()
}

pub fn list_models(endpoint: &str, timeout_secs: u64) -> Result<Vec<String>, LlmError> {
    let url = format!("{}/models", endpoint.trim_end_matches('/'));
    let response = agent(timeout_secs)
        .get(&url)
        .call()
        .map_err(|e| LlmError::Request(truncate(e.to_string())))?;
    let body = response
        .into_string()
        .map_err(|e| LlmError::Request(truncate(e.to_string())))?;
    let ids = parse_model_ids(&body)?;
    if ids.is_empty() {
        return Err(LlmError::Request("接口已连通，但没有返回模型 id".into()));
    }
    Ok(ids)
}

pub fn test_connection(endpoint: &str, timeout_secs: u64) -> Result<String, LlmError> {
    let ids = list_models(endpoint, timeout_secs)?;
    let preview: Vec<&str> = ids.iter().take(8).map(String::as_str).collect();
    let extra = if ids.len() > preview.len() {
        format!(" 等 {} 个", ids.len())
    } else {
        String::new()
    };
    Ok(format!("已连接，模型：{}{extra}", preview.join("、")))
}

#[derive(Debug, Clone)]
pub struct PolishCall {
    pub endpoint: String,
    pub model: String,
    pub timeout_secs: u64,
    pub temperature: f32,
    pub system_prompt: String,
    pub transcript: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolishText {
    pub text: String,
    pub model: String,
}

pub fn polish_chat(call: &PolishCall) -> Result<PolishText, LlmError> {
    if call.model.trim().is_empty() {
        return Err(LlmError::NotConfigured);
    }
    let url = format!("{}/chat/completions", call.endpoint.trim_end_matches('/'));
    let temperature = if call.temperature.is_finite() {
        call.temperature.clamp(0.0, 1.5)
    } else {
        0.2
    };
    let body = serde_json::json!({
        "model": call.model,
        "temperature": temperature,
        "messages": [
            { "role": "system", "content": call.system_prompt },
            { "role": "user", "content": call.transcript }
        ]
    });
    let response = agent(call.timeout_secs)
        .post(&url)
        .set("Content-Type", "application/json")
        .send_string(&body.to_string())
        .map_err(|e| LlmError::Request(truncate(e.to_string())))?;
    let raw = response
        .into_string()
        .map_err(|e| LlmError::Request(truncate(e.to_string())))?;
    let parsed: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| LlmError::Request(truncate(e.to_string())))?;
    let text = parsed
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| LlmError::Request("响应里没有文本".into()))?;
    let model = parsed
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or(call.model.as_str())
        .to_string();
    Ok(PolishText {
        text: text.to_string(),
        model,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entity_mode_prompt_includes_cards_and_forbids_description() {
        let prompt = compose_system_prompt(
            PolishMode::EntitySpelling,
            "unused",
            &["- 通富微电：半导体封测公司。".into()],
        );
        assert!(prompt.contains("专名校对"));
        assert!(prompt.contains("通富微电"));
        assert!(prompt.contains("不要把词条说明写进正文"));
        assert!(!prompt.contains("unused"));
    }

    #[test]
    fn light_mode_uses_polish_md() {
        let prompt = compose_system_prompt(PolishMode::LightPolish, "BASE", &[]);
        assert_eq!(prompt, "BASE");
    }

    #[test]
    fn validation_rejects_empty_and_leaked_description() {
        let empty = validate_polish("你好", "  ", &[]);
        assert!(!empty.accepted);
        let leaked = validate_polish(
            "通付微电",
            "通富微电是半导体封测公司，已上市",
            &["半导体封测公司，已上市".into()],
        );
        assert!(!leaked.accepted);
        let ok = validate_polish("通付微电", "通富微电", &["半导体封测公司".into()]);
        assert!(ok.accepted);
    }

    #[test]
    fn parses_openai_and_ollama_model_lists() {
        let openai = r#"{"data":[{"id":"qwen2.5:3b"},{"id":"llama3.2"}]}"#;
        assert_eq!(
            parse_model_ids(openai).unwrap(),
            vec!["qwen2.5:3b".to_string(), "llama3.2".to_string()]
        );
        let ollama = r#"{"models":[{"name":"qwen2.5:3b"}]}"#;
        assert_eq!(
            parse_model_ids(ollama).unwrap(),
            vec!["qwen2.5:3b".to_string()]
        );
    }
}
