//! Error codes from `docs/BACKEND_DESIGN.md` §11.

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorCode {
    #[serde(rename = "E_NOT_CONFIGURED")]
    NotConfigured,
    #[serde(rename = "E_MODEL_NOT_FOUND")]
    ModelNotFound,
    #[serde(rename = "E_HASH_MISMATCH")]
    HashMismatch,
    #[serde(rename = "E_DISK_FULL")]
    DiskFull,
    #[serde(rename = "E_DOWNLOAD_NETWORK")]
    DownloadNetwork,
    #[serde(rename = "E_SIDECAR_SPAWN")]
    SidecarSpawn,
    #[serde(rename = "E_SIDECAR_CRASH_LOOP")]
    SidecarCrashLoop,
    #[serde(rename = "E_LOAD_TIMEOUT")]
    LoadTimeout,
    #[serde(rename = "E_OOM")]
    Oom,
    #[serde(rename = "E_UNSUPPORTED_PLATFORM")]
    UnsupportedPlatform,
    #[serde(rename = "E_CONNECT")]
    Connect,
    #[serde(rename = "E_LAN_TOKEN_REQUIRED")]
    LanTokenRequired,
    #[serde(rename = "E_FALLBACK_UNAVAILABLE")]
    FallbackUnavailable,
    #[serde(rename = "E_TLS")]
    Tls,
    #[serde(rename = "E_AUTH")]
    Auth,
    #[serde(rename = "E_MODEL_UNAVAILABLE")]
    ModelUnavailable,
    #[serde(rename = "E_RATE_LIMIT")]
    RateLimit,
    #[serde(rename = "E_TIMEOUT")]
    Timeout,
    #[serde(rename = "E_BAD_RESPONSE")]
    BadResponse,
    #[serde(rename = "E_SWITCH_FAILED")]
    SwitchFailed,
    #[serde(rename = "E_CLOUD_NOT_ALLOWED")]
    CloudNotAllowed,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotConfigured => "E_NOT_CONFIGURED",
            Self::ModelNotFound => "E_MODEL_NOT_FOUND",
            Self::HashMismatch => "E_HASH_MISMATCH",
            Self::DiskFull => "E_DISK_FULL",
            Self::DownloadNetwork => "E_DOWNLOAD_NETWORK",
            Self::SidecarSpawn => "E_SIDECAR_SPAWN",
            Self::SidecarCrashLoop => "E_SIDECAR_CRASH_LOOP",
            Self::LoadTimeout => "E_LOAD_TIMEOUT",
            Self::Oom => "E_OOM",
            Self::UnsupportedPlatform => "E_UNSUPPORTED_PLATFORM",
            Self::Connect => "E_CONNECT",
            Self::LanTokenRequired => "E_LAN_TOKEN_REQUIRED",
            Self::FallbackUnavailable => "E_FALLBACK_UNAVAILABLE",
            Self::Tls => "E_TLS",
            Self::Auth => "E_AUTH",
            Self::ModelUnavailable => "E_MODEL_UNAVAILABLE",
            Self::RateLimit => "E_RATE_LIMIT",
            Self::Timeout => "E_TIMEOUT",
            Self::BadResponse => "E_BAD_RESPONSE",
            Self::SwitchFailed => "E_SWITCH_FAILED",
            Self::CloudNotAllowed => "E_CLOUD_NOT_ALLOWED",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserAction {
    StartSetup,
    Download,
    ImportDir,
    RedownloadFile,
    OpenStorageSettings,
    ResumeDownload,
    ChangeMirror,
    ViewLogs,
    SwitchModel,
    Retry,
    UseLocalAsr,
    RetryLater,
    OpenSettings,
    FillToken,
    DownloadLocalModel,
    ViewDetails,
    EditKey,
    PickModel,
    AllowCloudUpload,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackendErrorInfo {
    pub code: ErrorCode,
    pub message_zh: String,
    pub detail: String,
    pub actions: Vec<UserAction>,
}

#[derive(Debug, Error)]
pub enum BackendError {
    #[error(transparent)]
    Asr(#[from] smartvoice_asr::AsrError),
    #[error(transparent)]
    Llm(#[from] smartvoice_llm::LlmError),
    #[error("{message_zh}")]
    Failed {
        code: ErrorCode,
        message_zh: String,
        detail: String,
    },
}

impl BackendError {
    pub fn failed(info: BackendErrorInfo) -> Self {
        Self::Failed {
            code: info.code,
            message_zh: info.message_zh,
            detail: info.detail,
        }
    }

    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::Failed { code, .. } => Some(*code),
            Self::Asr(_) | Self::Llm(_) => None,
        }
    }

    /// Streaming (and anything else this process cannot do yet).
    pub fn unsupported(feature: &str) -> Self {
        Self::Failed {
            code: ErrorCode::UnsupportedPlatform,
            message_zh: format!("当前后端不支持{feature}"),
            detail: feature.to_string(),
        }
    }
}

/// `连接不上「{name}」（{api_url}）：{reason}` from §11 `E_CONNECT`.
pub fn connect_info(name: &str, api_url: &str, reason: &str) -> BackendErrorInfo {
    let reason = reason.trim();
    let message_zh = if name.is_empty() {
        format!("连接不上（{api_url}）：{reason}")
    } else {
        format!("连接不上「{name}」（{api_url}）：{reason}")
    };
    BackendErrorInfo {
        code: ErrorCode::Connect,
        message_zh,
        detail: redact_secrets(reason),
        actions: actions_for(ErrorCode::Connect),
    }
}

/// §11 `E_AUTH`. The status code stays in `detail`, not the notification line.
pub fn auth_info(name: &str, status: u16) -> BackendErrorInfo {
    let mut info = describe(ErrorCode::Auth, "", &format!("{name} HTTP {status}"));
    if !name.is_empty() {
        info.detail = format!("{name} HTTP {status}");
    }
    info
}

pub fn redact_secrets(text: &str) -> String {
    let mut out = text.to_string();
    for marker in ["Bearer ", "bearer "] {
        let mut search_from = 0;
        while search_from < out.len() {
            let Some(rel) = out[search_from..].find(marker) else {
                break;
            };
            let start = search_from + rel;
            let value_at = start + marker.len();
            let end = out[value_at..]
                .find(|ch: char| ch.is_whitespace() || ch == '"' || ch == '\'')
                .map(|rel| value_at + rel)
                .unwrap_or(out.len());
            if end > value_at {
                out.replace_range(value_at..end, "•••");
                search_from = value_at + "•••".len();
            } else {
                search_from = value_at;
            }
        }
    }
    out
}

pub fn describe(code: ErrorCode, subject: &str, detail: &str) -> BackendErrorInfo {
    let message_zh = match code {
        ErrorCode::NotConfigured => "还没设置识别模型".into(),
        ErrorCode::ModelNotFound => format!("没找到模型文件（已查找 {subject} 个位置）"),
        ErrorCode::HashMismatch => format!("模型文件 {subject} 校验失败，可能下载不完整"),
        ErrorCode::DiskFull => format!("磁盘空间不足：需要约 {subject}"),
        ErrorCode::DownloadNetwork => "下载中断，已保存进度".into(),
        ErrorCode::SidecarSpawn => "本地模型服务无法启动".into(),
        ErrorCode::SidecarCrashLoop => "本地模型服务多次意外退出，已停止自动重启".into(),
        ErrorCode::LoadTimeout => "模型加载超时".into(),
        ErrorCode::Oom => "内存不足，建议换更小的模型".into(),
        ErrorCode::UnsupportedPlatform => {
            "这台 Mac 不支持 MLX，请选择 whisper 或局域网服务器".into()
        }
        ErrorCode::Connect => {
            if subject.is_empty() {
                "连接不上后端".into()
            } else {
                format!("连接不上「{subject}」（{detail}）")
            }
        }
        ErrorCode::LanTokenRequired => "局域网服务需要设置访问 token".into(),
        ErrorCode::FallbackUnavailable => "本地也没有可用模型，录音已保存".into(),
        ErrorCode::Tls => "服务器证书无效".into(),
        ErrorCode::Auth => "API Key 无效或没有权限".into(),
        ErrorCode::ModelUnavailable => format!("服务器上没有模型 {subject}"),
        ErrorCode::RateLimit => "云端请求过于频繁，稍后重试".into(),
        ErrorCode::Timeout => "识别超时".into(),
        ErrorCode::BadResponse => "服务器返回了无法识别的结果".into(),
        ErrorCode::SwitchFailed => "切换失败，已保留原来的模型".into(),
        ErrorCode::CloudNotAllowed => "使用云端需要允许上传音频".into(),
    };
    BackendErrorInfo {
        code,
        message_zh,
        detail: detail.to_string(),
        actions: actions_for(code),
    }
}

fn actions_for(code: ErrorCode) -> Vec<UserAction> {
    match code {
        ErrorCode::NotConfigured => vec![UserAction::StartSetup],
        ErrorCode::ModelNotFound => vec![UserAction::Download, UserAction::ImportDir],
        ErrorCode::HashMismatch => vec![UserAction::RedownloadFile],
        ErrorCode::DiskFull => vec![UserAction::OpenStorageSettings],
        ErrorCode::DownloadNetwork => vec![UserAction::ResumeDownload, UserAction::ChangeMirror],
        ErrorCode::SidecarSpawn => vec![UserAction::ViewLogs, UserAction::SwitchModel],
        ErrorCode::SidecarCrashLoop => vec![UserAction::Retry, UserAction::SwitchModel],
        ErrorCode::LoadTimeout | ErrorCode::Timeout => vec![UserAction::Retry],
        ErrorCode::Oom => vec![UserAction::SwitchModel],
        ErrorCode::UnsupportedPlatform => vec![UserAction::StartSetup],
        ErrorCode::Connect => vec![
            UserAction::UseLocalAsr,
            UserAction::RetryLater,
            UserAction::OpenSettings,
        ],
        ErrorCode::LanTokenRequired => vec![UserAction::FillToken],
        ErrorCode::FallbackUnavailable => {
            vec![UserAction::DownloadLocalModel, UserAction::OpenSettings]
        }
        ErrorCode::Tls | ErrorCode::BadResponse | ErrorCode::SwitchFailed => {
            vec![UserAction::ViewDetails]
        }
        ErrorCode::Auth => vec![UserAction::EditKey],
        ErrorCode::ModelUnavailable => vec![UserAction::PickModel],
        ErrorCode::RateLimit => vec![],
        ErrorCode::CloudNotAllowed => vec![UserAction::AllowCloudUpload],
    }
}

/// Map a whisper-crate error onto a status payload.
///
/// In-process inference has no §11 code. The state machine still counts it as
/// a request failure (`E_TIMEOUT` is the code the second strike stores) but
/// the Chinese line says the local recognizer failed. `detail` is the
/// whisper.cpp message. Dictation still returns the original `AsrError`.
pub fn info_for_asr(err: &smartvoice_asr::AsrError, searched: usize) -> BackendErrorInfo {
    match err {
        smartvoice_asr::AsrError::NotConfigured => {
            describe(ErrorCode::NotConfigured, "", &err.to_string())
        }
        smartvoice_asr::AsrError::ModelMissing(detail) => {
            describe(ErrorCode::ModelNotFound, &searched.to_string(), detail)
        }
        smartvoice_asr::AsrError::HashMismatch(id, expected, got) => describe(
            ErrorCode::HashMismatch,
            id,
            &format!("expected {expected}, got {got}"),
        ),
        smartvoice_asr::AsrError::Download(detail) => {
            describe(ErrorCode::DownloadNetwork, "", detail)
        }
        smartvoice_asr::AsrError::Paused => describe(ErrorCode::DownloadNetwork, "", "paused"),
        smartvoice_asr::AsrError::Inference(detail) => BackendErrorInfo {
            code: ErrorCode::Timeout,
            message_zh: "本地识别失败".into(),
            detail: detail.clone(),
            actions: vec![UserAction::Retry, UserAction::ViewDetails],
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_serialize_as_documented() {
        assert_eq!(
            serde_json::to_string(&ErrorCode::SidecarCrashLoop).unwrap(),
            "\"E_SIDECAR_CRASH_LOOP\""
        );
        assert_eq!(
            ErrorCode::CloudNotAllowed.as_str(),
            serde_json::to_string(&ErrorCode::CloudNotAllowed)
                .unwrap()
                .trim_matches('"')
        );
        let info = describe(ErrorCode::SwitchFailed, "", "kept whisper");
        assert_eq!(info.message_zh, "切换失败，已保留原来的模型");
        let connect = connect_info(
            "3090 服务器",
            "http://192.168.1.50:30000/v1",
            "connection refused",
        );
        assert_eq!(
            connect.message_zh,
            "连接不上「3090 服务器」（http://192.168.1.50:30000/v1）：connection refused"
        );
        assert_eq!(connect.code, ErrorCode::Connect);
        assert_eq!(
            auth_info("云端接口", 401).message_zh,
            "API Key 无效或没有权限"
        );
        assert_eq!(
            redact_secrets("Authorization: Bearer super-secret-token failed"),
            "Authorization: Bearer ••• failed"
        );
        assert_eq!(info.actions, vec![UserAction::ViewDetails]);
        assert_eq!(
            serde_json::to_string(&UserAction::UseLocalAsr).unwrap(),
            "\"use_local_asr\""
        );
    }

    #[test]
    fn inference_message_is_local_and_keeps_timeout_code() {
        let info = info_for_asr(
            &smartvoice_asr::AsrError::Inference("ggml failed".into()),
            4,
        );
        assert_eq!(info.code, ErrorCode::Timeout);
        assert_eq!(info.message_zh, "本地识别失败");
        assert_eq!(info.detail, "ggml failed");
    }
}
