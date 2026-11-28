//! In-place selection rewrite, translation, and multi-turn Ask Card execution.

use serde::{Deserialize, Serialize};
use smartvoice_kb::{
    prompt_block, ContextSnapshot, EntityCard, KbStore, PrivacyScope, RetrievalOutcome, Tier,
    Transcript as KbTranscript,
};
use smartvoice_llm::{ask_system, llm_is_cloud, translate_system, ChatMessage};
use smartvoice_storage::HistoryRecord;
use uuid::Uuid;

use crate::{now_secs, CoreError, Engine};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssistMode {
    Rewrite,
    Translate,
    Ask,
}

impl AssistMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "translate" => Self::Translate,
            "ask" => Self::Ask,
            _ => Self::Rewrite,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rewrite => "rewrite",
            Self::Translate => "translate",
            Self::Ask => "ask",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssistTurn {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssistRequest {
    pub mode: AssistMode,
    #[serde(default)]
    pub selected_text: Option<String>,
    #[serde(default)]
    pub instruction: String,
    #[serde(default)]
    pub target_language: Option<String>,
    #[serde(default)]
    pub history: Vec<AssistTurn>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssistResponse {
    pub mode: AssistMode,
    pub result: String,
    pub model: String,
    pub applied_cards: Vec<String>,
    pub history_id: String,
    pub turns: Vec<AssistTurn>,
}

const MAX_HISTORY_TURNS: usize = 16;

fn build_user_prompt(
    mode: AssistMode,
    selected: Option<&str>,
    instruction: &str,
    target_language: &str,
    is_followup: bool,
) -> String {
    let inst = instruction.trim();
    let sel = selected.map(str::trim).filter(|s| !s.is_empty());

    if is_followup {
        if !inst.is_empty() {
            return inst.to_string();
        }
        return match mode {
            AssistMode::Rewrite => "请进一步精简并润色上面的结果。".into(),
            AssistMode::Translate => format!("请调整为更自然的{target_language}表达。"),
            AssistMode::Ask => "请补充说明。".into(),
        };
    }

    match (mode, sel, inst.is_empty()) {
        (AssistMode::Translate, Some(text), true) => {
            format!("[目标语言]\n{target_language}\n\n[原文]\n{text}")
        }
        (AssistMode::Translate, Some(text), false) => {
            format!("[目标语言]\n{target_language}\n\n[额外要求]\n{inst}\n\n[原文]\n{text}")
        }
        (AssistMode::Translate, None, false) => {
            format!("[目标语言]\n{target_language}\n\n[原文]\n{inst}")
        }
        (AssistMode::Rewrite, Some(text), true) => {
            format!("[选中文本]\n{text}\n\n[改写要求]\n润色这段文本，修正语病与错别字，使表达更清晰自然；只输出改写后的正文。")
        }
        (AssistMode::Rewrite, Some(text), false) => {
            format!("[选中文本]\n{text}\n\n[改写要求]\n{inst}\n\n只输出改写后的正文，不要附加解释或引号。")
        }
        (AssistMode::Rewrite, None, false) => {
            format!("[待改写文本]\n{inst}\n\n请润色并直接输出改写后的正文。")
        }
        (AssistMode::Ask, Some(text), true) => {
            format!("[选中文本]\n{text}\n\n[问题]\n请简明总结这段内容的核心要点。")
        }
        (AssistMode::Ask, Some(text), false) => {
            format!("[选中文本]\n{text}\n\n[问题]\n{inst}")
        }
        (AssistMode::Ask, None, false) => inst.to_string(),
        (_, None, true) => String::new(),
    }
}

pub(crate) fn build_assist_messages(
    req: &AssistRequest,
    prompt_block: &str,
) -> Result<(Vec<ChatMessage>, String), CoreError> {
    let target_lang = req
        .target_language
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("English");

    let system = match req.mode {
        AssistMode::Translate => translate_system(target_lang, prompt_block),
        AssistMode::Rewrite => ask_system(true, prompt_block),
        AssistMode::Ask => ask_system(false, prompt_block),
    };

    let is_followup = !req.history.is_empty();
    let user_content = build_user_prompt(
        req.mode,
        req.selected_text.as_deref(),
        &req.instruction,
        target_lang,
        is_followup,
    );
    if user_content.trim().is_empty() {
        return Err(CoreError::Message("请输入文本或指令后再执行".into()));
    }

    let mut messages = Vec::with_capacity(req.history.len() + 2);
    messages.push(ChatMessage::system(system));

    let skip = req.history.len().saturating_sub(MAX_HISTORY_TURNS);
    for turn in req.history.iter().skip(skip) {
        let role = turn.role.trim();
        let content = turn.content.trim();
        if content.is_empty() {
            continue;
        }
        match role {
            "user" => messages.push(ChatMessage::user(content)),
            "assistant" => messages.push(ChatMessage::assistant(content)),
            _ => {}
        }
    }
    messages.push(ChatMessage::user(user_content.clone()));
    Ok((messages, user_content))
}

const MAX_ASSIST_CARDS: usize = 6;

fn collect_assist_cards(
    kb: &KbStore,
    outcome: &RetrievalOutcome,
    cloud_llm: bool,
) -> Vec<EntityCard> {
    let mut out: Vec<EntityCard> = Vec::new();
    let mut seen: Vec<String> = Vec::new();

    for card in &outcome.inject_cards {
        if cloud_llm && card.privacy_scope == PrivacyScope::NeverCloud {
            continue;
        }
        if !seen.contains(&card.id) {
            seen.push(card.id.clone());
            out.push(card.clone());
        }
    }

    for hit in &outcome.hits {
        if out.len() >= MAX_ASSIST_CARDS {
            break;
        }
        if !hit.kept || hit.tier != Tier::High || seen.contains(&hit.card_id) {
            continue;
        }
        if let Ok(card) = kb.get_card(&hit.card_id) {
            if cloud_llm && card.privacy_scope == PrivacyScope::NeverCloud {
                continue;
            }
            seen.push(card.id.clone());
            out.push(card);
        }
    }
    out.truncate(MAX_ASSIST_CARDS);
    out
}

impl Engine {
    /// Run a Rewrite / Translate / Ask request against the configured LLM with KB
    /// entity cards (respecting `never_cloud` privacy) and multi-turn context.
    pub fn assist(&mut self, req: AssistRequest) -> Result<AssistResponse, CoreError> {
        let query_text = [
            req.selected_text.as_deref().unwrap_or(""),
            req.instruction.as_str(),
        ]
        .join("\n");

        let ctx = ContextSnapshot {
            cloud_llm: llm_is_cloud(&self.settings.llm_base_url),
            allow_retrieval: true,
            ..ContextSnapshot::default()
        };
        let outcome = self.kb.retrieve(
            &KbTranscript {
                text: query_text,
                detected_language: self.settings.language.clone(),
                token_conf: Vec::new(),
            },
            &ctx,
        )?;

        let assist_cards = collect_assist_cards(&self.kb, &outcome, ctx.cloud_llm);
        let cards_prompt = prompt_block(&assist_cards);
        let (messages, user_content) = build_assist_messages(&req, &cards_prompt)?;

        if !self.session_live() {
            self.backends.sync_llm(
                self.settings.llm_enabled,
                &self.settings.llm_base_url,
                &self.settings.llm_model,
            );
        }

        let resp = self
            .backends
            .chat_assist(&messages)
            .map_err(|err| CoreError::Message(err.to_string()))?;

        let result_text = resp.text.trim().to_string();
        let applied_cards: Vec<String> =
            assist_cards.iter().map(|card| card.name.clone()).collect();
        let applied_ids: Vec<String> = assist_cards.iter().map(|card| card.id.clone()).collect();
        if !applied_ids.is_empty() {
            let _ = self.kb.record_applied(&applied_ids);
        }

        let history_id = Uuid::new_v4().to_string();
        let source_summary = match (
            req.selected_text
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            req.instruction.trim(),
        ) {
            (Some(sel), "") => sel.to_string(),
            (Some(sel), inst) => format!("{inst}\n---\n{sel}"),
            (None, inst) => inst.to_string(),
        };
        let rec = HistoryRecord {
            id: history_id.clone(),
            mode: req.mode.as_str().to_string(),
            transcript: source_summary,
            refined_text: result_text.clone(),
            duration_ms: 0,
            audio_path: None,
            model: Some(resp.model.clone()),
            created_at: now_secs(),
        };
        self.kb.db().insert_history(&rec)?;

        let mut turns = req.history;
        turns.push(AssistTurn {
            role: "user".into(),
            content: user_content,
        });
        turns.push(AssistTurn {
            role: "assistant".into(),
            content: result_text.clone(),
        });

        Ok(AssistResponse {
            mode: req.mode,
            result: result_text,
            model: resp.model,
            applied_cards,
            history_id,
            turns,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    use crate::tests_support::test_engine;
    use smartvoice_kb::{EntityCard, PrivacyScope};

    fn spawn_mock_llm(reply: &'static str) -> (String, Arc<Mutex<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let captured = Arc::new(Mutex::new(String::new()));
        let captured_clone = Arc::clone(&captured);
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_bytes = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut expected_total: Option<usize> = None;
                loop {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    req_bytes.extend_from_slice(&tmp[..n]);
                    if expected_total.is_none() {
                        if let Some(pos) = req_bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                            let header_end = pos + 4;
                            let headers = String::from_utf8_lossy(&req_bytes[..header_end]);
                            let content_len = headers
                                .lines()
                                .find_map(|line| {
                                    let (k, v) = line.split_once(':')?;
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        v.trim().parse::<usize>().ok()
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);
                            expected_total = Some(header_end + content_len);
                        }
                    }
                    if let Some(total) = expected_total {
                        if req_bytes.len() >= total {
                            break;
                        }
                    }
                }
                let raw = String::from_utf8_lossy(&req_bytes).to_string();
                *captured_clone.lock().unwrap() = raw;
                let body = serde_json::json!({
                    "model": "mock-llm",
                    "choices": [{
                        "message": { "role": "assistant", "content": reply }
                    }]
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });
        (format!("http://{addr}/v1"), captured)
    }

    #[test]
    fn build_assist_messages_supports_multiturn_and_translate() {
        let req = AssistRequest {
            mode: AssistMode::Translate,
            selected_text: Some("你好世界".into()),
            instruction: String::new(),
            target_language: Some("English".into()),
            history: vec![],
        };
        let (msgs, _) = build_assist_messages(&req, "").unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].role, "system");
        assert!(msgs[0].content.contains("English"));
        assert!(msgs[1].content.contains("你好世界"));

        let followup = AssistRequest {
            mode: AssistMode::Rewrite,
            selected_text: Some("原文".into()),
            instruction: "更正式一点".into(),
            target_language: None,
            history: vec![
                AssistTurn {
                    role: "user".into(),
                    content: "润色原文".into(),
                },
                AssistTurn {
                    role: "assistant".into(),
                    content: "第一次结果".into(),
                },
            ],
        };
        let (msgs2, _) = build_assist_messages(&followup, "").unwrap();
        assert_eq!(msgs2.len(), 4);
        assert_eq!(msgs2[1].role, "user");
        assert_eq!(msgs2[2].role, "assistant");
        assert_eq!(msgs2[3].content, "更正式一点");
    }

    #[test]
    fn assist_runs_against_mock_llm_persists_history_and_injects_local_cards() {
        let (base_url, captured) = spawn_mock_llm("SmartVoice 改写后的文本");
        let mut engine = test_engine();
        engine.settings.llm_base_url = base_url;
        engine.settings.llm_model = "mock-llm".into();

        let mut card = EntityCard::new("card-sv", "SmartVoice");
        card.privacy_scope = PrivacyScope::NeverCloud;
        card.description = "桌面 AI 语音输入法".into();
        engine.upsert_card(card).unwrap();

        let resp = engine
            .assist(AssistRequest {
                mode: AssistMode::Rewrite,
                selected_text: Some("SmartVoice 很好用但是有点啰嗦".into()),
                instruction: "更精炼".into(),
                target_language: None,
                history: vec![],
            })
            .unwrap();

        assert_eq!(resp.result, "SmartVoice 改写后的文本");
        assert_eq!(resp.model, "mock-llm");
        assert_eq!(resp.turns.len(), 2);
        assert!(resp.applied_cards.contains(&"SmartVoice".to_string()));

        let req_body = captured.lock().unwrap().clone();
        assert!(req_body.contains("SmartVoice"));
        assert!(req_body.contains("更精炼"));

        let history = engine.list_history(10).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].mode, "rewrite");
        assert_eq!(history[0].refined_text, "SmartVoice 改写后的文本");
    }

    #[test]
    fn never_cloud_card_is_excluded_when_llm_endpoint_is_remote() {
        let mut engine = test_engine();
        engine.settings.llm_base_url = "https://api.openai.com/v1".into();
        let mut card = EntityCard::new("card-secret", "SecretProjectX");
        card.privacy_scope = PrivacyScope::NeverCloud;
        card.description = "机密项目".into();
        engine.upsert_card(card).unwrap();

        let ctx = ContextSnapshot {
            cloud_llm: llm_is_cloud(&engine.settings.llm_base_url),
            allow_retrieval: true,
            ..ContextSnapshot::default()
        };
        assert!(ctx.cloud_llm);
        let outcome = engine
            .kb
            .retrieve(
                &KbTranscript {
                    text: "帮我润色关于 SecretProjectX 的总结".into(),
                    detected_language: None,
                    token_conf: Vec::new(),
                },
                &ctx,
            )
            .unwrap();
        assert!(
            outcome.inject_cards.is_empty(),
            "never_cloud cards must not leak to cloud LLM"
        );
        assert!(
            collect_assist_cards(&engine.kb, &outcome, ctx.cloud_llm).is_empty(),
            "assist card collector must not leak high-tier never_cloud cards to cloud LLM"
        );
        assert_eq!(
            collect_assist_cards(&engine.kb, &outcome, false)
                .into_iter()
                .map(|c| c.name)
                .collect::<Vec<_>>(),
            vec!["SecretProjectX".to_string()],
            "local LLM should receive matched high-tier cards"
        );
    }
}
