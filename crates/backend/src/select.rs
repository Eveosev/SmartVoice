//! B1 backend selection. ASR and LLM are chosen independently.

use crate::types::BackendKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedBackends {
    pub asr_kind: BackendKind,
    pub asr_model: String,
    pub llm_kind: BackendKind,
    pub llm_model: String,
    pub llm_endpoint: String,
}

/// B1 ships one ASR adapter and one polish adapter.
///
/// Any model id, including a future MLX id, still selects `whisper_inproc`.
/// The polish client is the OpenAI-compatible one already on main; its kind is
/// `ollama` because that is the default endpoint family in the design
/// (`127.0.0.1:11434/v1`). PR #4's extra polish controls are not merged, so
/// they are not selected here.
pub fn select_backends(asr_model: &str, llm_model: &str, llm_endpoint: &str) -> SelectedBackends {
    SelectedBackends {
        asr_kind: BackendKind::WhisperInproc,
        asr_model: asr_model.to_string(),
        llm_kind: BackendKind::Ollama,
        llm_model: llm_model.to_string(),
        llm_endpoint: llm_endpoint.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asr_and_llm_are_selected_independently() {
        let base = select_backends("whisper-base", "qwen2.5:3b", "http://127.0.0.1:11434/v1");
        assert_eq!(base.asr_kind, BackendKind::WhisperInproc);
        assert_eq!(base.llm_kind, BackendKind::Ollama);

        let other_asr = select_backends("whisper-small", "qwen2.5:3b", "http://127.0.0.1:11434/v1");
        assert_eq!(other_asr.asr_model, "whisper-small");
        assert_eq!(other_asr.llm_model, base.llm_model);
        assert_eq!(other_asr.llm_endpoint, base.llm_endpoint);
        assert_eq!(other_asr.asr_kind, BackendKind::WhisperInproc);

        let other_llm =
            select_backends("whisper-base", "qwen2.5:7b", "http://192.168.1.8:11434/v1");
        assert_eq!(other_llm.asr_model, base.asr_model);
        assert_eq!(other_llm.asr_kind, base.asr_kind);
        assert_eq!(other_llm.llm_model, "qwen2.5:7b");
        assert_eq!(other_llm.llm_endpoint, "http://192.168.1.8:11434/v1");
        assert_ne!(other_llm.llm_model, base.llm_model);
    }

    #[test]
    fn b1_does_not_select_mlx_lan_or_cloud_for_any_model_id() {
        for model in ["whisper-tiny", "whisper-base", "qwen3-asr-0.6b", ""] {
            let selected = select_backends(model, "qwen2.5:3b", "https://api.openai.com/v1");
            assert_eq!(selected.asr_kind, BackendKind::WhisperInproc);
            assert_ne!(selected.asr_kind, BackendKind::MlxSidecar);
            assert_ne!(selected.asr_kind, BackendKind::LanServer);
            assert_ne!(selected.asr_kind, BackendKind::CloudOpenai);
            assert_eq!(selected.llm_kind, BackendKind::Ollama);
            assert_ne!(selected.llm_kind, BackendKind::CloudOpenai);
        }
    }
}
