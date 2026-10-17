//! Confirm-before-fallback for user-supplied API URLs.
//!
//! Nothing here pastes text or focuses a window. The engine stores recovered
//! transcripts in history and leaves injection to the normal whisper path.

use smartvoice_audio::AudioChunk;

use crate::error::{describe, BackendErrorInfo, ErrorCode};
use crate::pending::{PendingQueue, PushOutcome};
use crate::state::{Machine, MachineInput};
use crate::types::{BackendKind, BackendState, FallbackDecision};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreachableOutcome {
    pub push: PushOutcome,
    pub auto_paste: bool,
    pub notice: String,
    pub state: BackendState,
}

pub fn note_unreachable(
    machine: &mut Machine,
    queue: &mut PendingQueue,
    audio: &AudioChunk,
    history_id: &str,
    info: BackendErrorInfo,
) -> UnreachableOutcome {
    machine.transition(MachineInput::RemoteUnreachable {
        code: info.code,
        detail: info.detail.clone(),
    });
    machine.transition(MachineInput::ConsiderFallback);
    let notice = notice_for(machine, &info);
    let push = queue.push(audio, history_id, machine.last_error.unwrap_or(info.code));
    UnreachableOutcome {
        push,
        auto_paste: false,
        notice,
        state: machine.state,
    }
}

pub fn decide(machine: &mut Machine, decision: FallbackDecision, remember: bool) -> BackendState {
    match decision {
        FallbackDecision::Local => {
            machine.transition(MachineInput::UserChoseLocal { remember });
        }
        FallbackDecision::RetryLater => {
            machine.transition(MachineInput::UserChoseRetryLater { remember });
        }
        FallbackDecision::OpenSettings => {}
    }
    machine.state
}

fn notice_for(machine: &Machine, info: &BackendErrorInfo) -> String {
    match machine.last_error {
        Some(ErrorCode::FallbackUnavailable) => {
            describe(ErrorCode::FallbackUnavailable, "", &info.message_zh).message_zh
        }
        _ => info.message_zh.clone(),
    }
}

pub fn validate_asr_choice(
    kind: BackendKind,
    endpoint: &str,
    has_token: bool,
    allow_cloud: bool,
) -> Result<(), BackendErrorInfo> {
    match kind {
        BackendKind::WhisperInproc | BackendKind::Ollama => Ok(()),
        BackendKind::MlxSidecar => {
            let code = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                ErrorCode::SwitchFailed
            } else {
                ErrorCode::UnsupportedPlatform
            };
            Err(describe(
                code,
                "",
                "MLX sidecar is packaged in a later milestone",
            ))
        }
        BackendKind::LanServer => {
            if endpoint.trim().is_empty() {
                return Err(describe(ErrorCode::NotConfigured, "", "empty lan endpoint"));
            }
            if !is_http_url(endpoint) {
                return Err(describe(
                    ErrorCode::Connect,
                    "局域网服务",
                    "endpoint must start with http:// or https://",
                ));
            }
            if !has_token {
                return Err(describe(ErrorCode::LanTokenRequired, "", endpoint.trim()));
            }
            Ok(())
        }
        BackendKind::CloudOpenai => {
            if !allow_cloud {
                return Err(describe(
                    ErrorCode::CloudNotAllowed,
                    "",
                    "allow_cloud_audio_upload is off",
                ));
            }
            if endpoint.trim().is_empty() || !is_http_url(endpoint) {
                return Err(describe(
                    ErrorCode::NotConfigured,
                    "",
                    "cloud endpoint is empty",
                ));
            }
            Ok(())
        }
    }
}

pub fn is_http_url(endpoint: &str) -> bool {
    let value = endpoint.trim();
    value.starts_with("http://") || value.starts_with("https://")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::connect_info;
    use crate::state::ServiceOrigin;
    use crate::types::FallbackPolicy;

    fn audio() -> AudioChunk {
        AudioChunk {
            sample_rate_hz: 16_000,
            channels: 1,
            pcm: vec![0; 8],
        }
    }

    fn machine(policy: FallbackPolicy, local: bool) -> Machine {
        let mut machine = Machine::new(ServiceOrigin::UserUrl);
        machine.state = BackendState::Ready;
        machine.fallback_policy = policy;
        machine.local_whisper_available = local;
        machine
    }

    fn queue(max: usize) -> PendingQueue {
        let dir = std::env::temp_dir().join(format!("sv-fb-{}-{}", std::process::id(), max));
        let _ = std::fs::remove_dir_all(&dir);
        PendingQueue::new(dir, max)
    }

    fn down() -> BackendErrorInfo {
        connect_info(
            "3090 服务器",
            "http://192.168.1.50:30000/v1",
            "connection refused",
        )
    }

    #[test]
    fn ask_buffers_without_falling_back_until_the_user_decides() {
        let mut machine = machine(FallbackPolicy::Ask, true);
        let mut queue = queue(20);
        let outcome = note_unreachable(&mut machine, &mut queue, &audio(), "h1", down());
        assert_eq!(outcome.state, BackendState::AwaitingFallbackConfirm);
        assert!(!outcome.auto_paste);
        assert!(outcome.notice.contains("192.168.1.50"));
        assert!(outcome.notice.contains("connection refused"));
        assert_eq!(queue.len(), 1);
        assert!(!machine.fallback_active);

        assert_eq!(
            decide(&mut machine, FallbackDecision::Local, true),
            BackendState::DegradedLocal
        );
        assert_eq!(machine.fallback_policy, FallbackPolicy::Always);
        assert!(machine.fallback_active);

        let mut waiting = machine;
        waiting.state = BackendState::AwaitingFallbackConfirm;
        waiting.fallback_policy = FallbackPolicy::Ask;
        let mut open_settings = waiting.clone();
        assert_eq!(
            decide(&mut waiting, FallbackDecision::RetryLater, true),
            BackendState::Unavailable
        );
        assert_eq!(waiting.fallback_policy, FallbackPolicy::Never);

        let before = open_settings.fallback_policy;
        assert_eq!(
            decide(&mut open_settings, FallbackDecision::OpenSettings, true),
            BackendState::AwaitingFallbackConfirm
        );
        assert_eq!(open_settings.fallback_policy, before);
        let _ = std::fs::remove_dir_all(queue.dir());
    }

    #[test]
    fn always_marks_degraded_and_never_stays_unavailable() {
        let mut always = machine(FallbackPolicy::Always, true);
        let mut queue = queue(20);
        let outcome = note_unreachable(&mut always, &mut queue, &audio(), "h", down());
        assert_eq!(outcome.state, BackendState::DegradedLocal);
        assert!(always.fallback_active);
        assert!(!outcome.auto_paste);

        let mut never = machine(FallbackPolicy::Never, true);
        let outcome = note_unreachable(&mut never, &mut queue, &audio(), "h2", down());
        assert_eq!(outcome.state, BackendState::Unavailable);
        assert!(!never.fallback_active);
        assert_eq!(queue.len(), 2);
        let _ = std::fs::remove_dir_all(queue.dir());
    }

    #[test]
    fn missing_local_model_does_not_degrade() {
        let mut machine = machine(FallbackPolicy::Ask, false);
        let mut queue = queue(4);
        let outcome = note_unreachable(&mut machine, &mut queue, &audio(), "h", down());
        assert_eq!(outcome.state, BackendState::Unavailable);
        assert_eq!(machine.last_error, Some(ErrorCode::FallbackUnavailable));
        assert_eq!(outcome.notice, "本地也没有可用模型，录音已保存");
        assert!(!outcome.auto_paste);
        let _ = std::fs::remove_dir_all(queue.dir());
    }

    #[test]
    fn in_process_origin_is_not_asked_to_fall_back() {
        let mut machine = Machine::new(ServiceOrigin::InProc);
        machine.state = BackendState::Ready;
        let mut queue = queue(4);
        let outcome = note_unreachable(&mut machine, &mut queue, &audio(), "h", down());
        assert_eq!(outcome.state, BackendState::Unavailable);
        assert_ne!(outcome.state, BackendState::AwaitingFallbackConfirm);
        assert_ne!(outcome.state, BackendState::DegradedLocal);
        let _ = std::fs::remove_dir_all(queue.dir());
    }

    #[test]
    fn lan_requires_a_token_and_cloud_requires_consent() {
        let missing = validate_asr_choice(
            BackendKind::LanServer,
            "http://10.0.0.8:8000/v1",
            false,
            false,
        )
        .unwrap_err();
        assert_eq!(missing.code, ErrorCode::LanTokenRequired);
        assert_eq!(missing.message_zh, "局域网服务需要设置访问 token");
        assert!(validate_asr_choice(
            BackendKind::LanServer,
            "http://10.0.0.8:8000/v1",
            true,
            false
        )
        .is_ok());
        let cloud = validate_asr_choice(
            BackendKind::CloudOpenai,
            "https://api.example.com/v1",
            true,
            false,
        )
        .unwrap_err();
        assert_eq!(cloud.code, ErrorCode::CloudNotAllowed);
        assert_eq!(cloud.message_zh, "使用云端需要允许上传音频");
        assert!(validate_asr_choice(
            BackendKind::CloudOpenai,
            "https://api.example.com/v1",
            false,
            true
        )
        .is_ok());
        assert!(validate_asr_choice(BackendKind::WhisperInproc, "", false, false).is_ok());
    }
}
