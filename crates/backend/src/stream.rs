//! Streaming ASR seam.
//!
//! Rolling whisper lives in [`crate::rolling`]. Native segment events are pinned
//! in `docs/streaming/SGLANG_OMNI_STREAM_API.md`; `NativeOmniStream` lands in M1-7.

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};
use std::fmt;

use crate::error::BackendError;
use crate::traits::StreamCap;

/// What this session will actually run after the settings switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamMode {
    Batch,
    Rolling,
    Native,
}

/// Per-backend capability plus the master switch.
///
/// Choosing among backends (native sidecar ready, else whisper) is
/// [`prefer_stream`]. This function only interprets the backend already selected.
pub fn negotiate_stream(streaming_enabled: bool, cap: StreamCap) -> StreamMode {
    if !streaming_enabled {
        return StreamMode::Batch;
    }
    match cap {
        StreamCap::Native => StreamMode::Native,
        StreamCap::Rolling => StreamMode::Rolling,
        StreamCap::None => StreamMode::Batch,
    }
}

/// Milestone-1 order: native sidecar, else local whisper rolling, else batch.
///
/// This picks among engines that are already acceptable substitutes. A session
/// must not call it to replace a user-chosen LAN or cloud backend. That path
/// uses [`selected_stream_cap`] so the selected kind stays put.
pub fn prefer_stream(
    streaming_enabled: bool,
    native_ready: bool,
    whisper_ready: bool,
) -> StreamMode {
    if !streaming_enabled {
        return StreamMode::Batch;
    }
    if native_ready {
        StreamMode::Native
    } else if whisper_ready {
        StreamMode::Rolling
    } else {
        StreamMode::Batch
    }
}

/// Shown when streaming was requested and this session still finishes in batch.
pub const BATCH_FALLBACK_NOTICE: &str = "当前后端不支持边说边出字，松开后识别";

/// Local sglang-omni was requested and is not healthy. Whisper still runs.
pub const OMNI_WHISPER_FALLBACK_NOTICE: &str = "本机 sglang-omni 未就绪，已改用本地 whisper";

/// Session choice for M1-6.
///
/// A healthy local omni service reports [`StreamMode::Native`] so M1-7 can
/// open the realtime socket. This function does not open that socket. When
/// omni was requested and is down, whisper rolling (or batch) is used and the
/// caller shows a warning. A user-supplied URL never moves to whisper here.
pub fn negotiate_local_omni(
    streaming_enabled: bool,
    kind: crate::types::BackendKind,
    omni_requested: bool,
    omni_healthy: bool,
    whisper_ready: bool,
) -> (StreamMode, Option<&'static str>) {
    if kind.is_user_url() {
        let cap = selected_stream_cap(kind, false, false);
        return session_stream_choice(streaming_enabled, cap);
    }
    if omni_requested && omni_healthy {
        return session_stream_choice(streaming_enabled, crate::traits::StreamCap::Native);
    }
    if omni_requested {
        if !streaming_enabled {
            return (StreamMode::Batch, None);
        }
        if whisper_ready {
            return (StreamMode::Rolling, Some(OMNI_WHISPER_FALLBACK_NOTICE));
        }
        return (StreamMode::Batch, Some(OMNI_WHISPER_FALLBACK_NOTICE));
    }
    let cap = selected_stream_cap(kind, false, whisper_ready);
    session_stream_choice(streaming_enabled, cap)
}

/// Capability of the backend the user already selected.
///
/// Native is only the local sidecar, and only when that sidecar is ready.
/// Rolling is only local whisper with a model file on disk. A user URL, or a
/// sidecar that is not up, stays `None` instead of silently moving to whisper.
pub fn selected_stream_cap(
    kind: crate::types::BackendKind,
    native_ready: bool,
    whisper_ready: bool,
) -> StreamCap {
    use crate::types::BackendKind;
    match kind {
        BackendKind::MlxSidecar if native_ready => StreamCap::Native,
        BackendKind::WhisperInproc if whisper_ready => StreamCap::Rolling,
        _ => StreamCap::None,
    }
}

/// Freeze this at session start. Decoders are not opened here.
pub fn session_stream_choice(
    streaming_enabled: bool,
    cap: StreamCap,
) -> (StreamMode, Option<&'static str>) {
    let mode = negotiate_stream(streaming_enabled, cap);
    let notice = (streaming_enabled && mode == StreamMode::Batch).then_some(BATCH_FALLBACK_NOTICE);
    (mode, notice)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamConfig {
    pub language: Option<String>,
    pub hotwords: Vec<String>,
    pub prompt_suffix: String,
    pub hop_ms: u32,
    pub window_ms: u32,
    pub lookback_ms: u32,
    pub min_speech_ms: u32,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            language: Some("zh".into()),
            hotwords: Vec::new(),
            prompt_suffix: String::new(),
            hop_ms: 400,
            window_ms: 1_200,
            lookback_ms: 8_000,
            min_speech_ms: 280,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HotwordDelta {
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

/// One decoder view of a time span. Native segment replacements arrive as a
/// fresh `units` list for the same region, not as an append-only delta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hypothesis {
    pub region_start_ms: u64,
    /// Exclusive audio end for a rolling window. Native cumulative streams omit it.
    pub region_end_ms: Option<u64>,
    pub text: String,
    pub is_final: bool,
    pub model: String,
    /// Wall time of the decode that produced this hypothesis. `0` when unknown.
    pub decode_ms: u64,
}

/// Draft-step counters. `rtf` is mean step time divided by the audio window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StreamStats {
    pub steps: u64,
    pub dropped: u64,
    pub mean_step_ms: u64,
    pub last_step_ms: u64,
    pub window_ms: u32,
    pub rtf: f32,
}

impl Default for StreamStats {
    fn default() -> Self {
        Self {
            steps: 0,
            dropped: 0,
            mean_step_ms: 0,
            last_step_ms: 0,
            window_ms: 0,
            rtf: 0.0,
        }
    }
}

#[async_trait::async_trait]
pub trait AsrStream: Send {
    async fn push(&mut self, frame: &[i16], t0_ms: u64) -> Result<(), BackendError> {
        self.push_pcm(frame, t0_ms)
    }
    async fn poll(&mut self) -> Result<Option<Hypothesis>, BackendError> {
        self.poll_hyp()
    }
    fn update_hotwords(&mut self, delta: &HotwordDelta);
    async fn cancel(&mut self) {
        self.shutdown();
    }

    /// Sync append. The default drives [`Self::push`] for scripted test doubles.
    /// Rolling overrides this and does not call back into `push`.
    fn push_pcm(&mut self, frame: &[i16], t0_ms: u64) -> Result<(), BackendError> {
        crate::runtime::block_on(self.push(frame, t0_ms))
    }
    fn poll_hyp(&mut self) -> Result<Option<Hypothesis>, BackendError> {
        crate::runtime::block_on(self.poll())
    }
    fn set_speech(&mut self, ok: bool) {
        let _ = ok;
    }
    fn set_lock_ms(&mut self, ms: u64) {
        let _ = ms;
    }
    fn set_prompt(&mut self, prompt: &str) {
        let _ = prompt;
    }
    fn stats(&self) -> StreamStats {
        StreamStats::default()
    }
    /// True when release gave up waiting for an in-flight draft step.
    fn abandoned(&self) -> bool {
        false
    }
    fn shutdown(&mut self) {}
}

/// `StreamCap` stored as a string. A historical bool `false` is `None` and
/// `true` is `Native` (the reserved flag meant "streaming exists"; native is
/// that path). Nothing in the repo persisted this value before M1-1.
impl Serialize for StreamCap {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(match self {
            StreamCap::None => "none",
            StreamCap::Rolling => "rolling",
            StreamCap::Native => "native",
        })
    }
}

impl<'de> Deserialize<'de> for StreamCap {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct CapVisitor;
        impl Visitor<'_> for CapVisitor {
            type Value = StreamCap;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("none, rolling, native, or a bool")
            }

            fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(if value {
                    StreamCap::Native
                } else {
                    StreamCap::None
                })
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                match value {
                    "none" | "batch" => Ok(StreamCap::None),
                    "rolling" => Ok(StreamCap::Rolling),
                    "native" => Ok(StreamCap::Native),
                    other => Err(E::unknown_variant(other, &["none", "rolling", "native"])),
                }
            }
        }
        deserializer.deserialize_any(CapVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::block_on;
    use crate::traits::AsrBackend;
    use crate::whisper::WhisperInProc;
    use async_trait::async_trait;

    #[test]
    fn negotiate_respects_switch_and_capability() {
        assert_eq!(
            negotiate_stream(false, StreamCap::Native),
            StreamMode::Batch
        );
        assert_eq!(
            negotiate_stream(true, StreamCap::Native),
            StreamMode::Native
        );
        assert_eq!(
            negotiate_stream(true, StreamCap::Rolling),
            StreamMode::Rolling
        );
        assert_eq!(negotiate_stream(true, StreamCap::None), StreamMode::Batch);
    }

    #[test]
    fn prefer_native_then_whisper_then_batch() {
        assert_eq!(prefer_stream(true, true, true), StreamMode::Native);
        assert_eq!(prefer_stream(true, false, true), StreamMode::Rolling);
        assert_eq!(prefer_stream(true, false, false), StreamMode::Batch);
        assert_eq!(prefer_stream(false, true, true), StreamMode::Batch);
    }

    #[test]
    fn session_keeps_the_selected_backend() {
        use crate::types::BackendKind;

        let native = selected_stream_cap(BackendKind::MlxSidecar, true, true);
        assert_eq!(
            session_stream_choice(true, native),
            (StreamMode::Native, None)
        );
        let rolling = selected_stream_cap(BackendKind::WhisperInproc, false, true);
        assert_eq!(
            session_stream_choice(true, rolling),
            (StreamMode::Rolling, None)
        );
        let missing = selected_stream_cap(BackendKind::WhisperInproc, false, false);
        let (mode, notice) = session_stream_choice(true, missing);
        assert_eq!(mode, StreamMode::Batch);
        assert_eq!(notice, Some(BATCH_FALLBACK_NOTICE));
        assert!(notice.unwrap().contains("边说边出字"));

        assert_eq!(
            selected_stream_cap(BackendKind::LanServer, false, true),
            StreamCap::None
        );
        assert_eq!(
            selected_stream_cap(BackendKind::CloudOpenai, true, true),
            StreamCap::None
        );
        assert_eq!(
            selected_stream_cap(BackendKind::MlxSidecar, false, true),
            StreamCap::None
        );
        let (mode, notice) = negotiate_local_omni(true, BackendKind::MlxSidecar, true, false, true);
        assert_eq!(mode, StreamMode::Rolling);
        assert_eq!(notice, Some(OMNI_WHISPER_FALLBACK_NOTICE));
        assert_eq!(
            negotiate_local_omni(true, BackendKind::MlxSidecar, true, true, true).0,
            StreamMode::Native
        );
        assert_eq!(
            negotiate_local_omni(false, BackendKind::MlxSidecar, true, true, true).0,
            StreamMode::Batch
        );
        assert_eq!(
            negotiate_local_omni(true, BackendKind::LanServer, true, false, true).0,
            StreamMode::Batch
        );
        assert!(
            negotiate_local_omni(true, BackendKind::LanServer, true, false, true)
                .1
                .unwrap()
                .contains("边说边出字")
        );
        assert_eq!(
            negotiate_local_omni(true, BackendKind::WhisperInproc, false, false, true).0,
            StreamMode::Rolling
        );
        assert_eq!(
            session_stream_choice(false, StreamCap::Native),
            (StreamMode::Batch, None)
        );
        assert_eq!(
            session_stream_choice(false, StreamCap::None),
            (StreamMode::Batch, None)
        );
    }

    #[test]
    fn stream_cap_accepts_legacy_bool() {
        assert_eq!(
            serde_json::from_str::<StreamCap>("false").unwrap(),
            StreamCap::None
        );
        assert_eq!(
            serde_json::from_str::<StreamCap>("true").unwrap(),
            StreamCap::Native
        );
        assert_eq!(
            serde_json::from_str::<StreamCap>(r#""rolling""#).unwrap(),
            StreamCap::Rolling
        );
        assert_eq!(
            serde_json::to_string(&StreamCap::None).unwrap(),
            r#""none""#
        );
    }

    #[test]
    fn whisper_cannot_open_a_stream_yet() {
        let backend = WhisperInProc::new("whisper-base");
        let err = match backend.open_stream(StreamConfig::default()) {
            Err(err) => err,
            Ok(_) => panic!("whisper must not open a stream yet"),
        };
        assert_eq!(
            err.code(),
            Some(crate::error::ErrorCode::UnsupportedPlatform)
        );
        let message = err.to_string();
        assert!(message.contains("边说边出字"), "{message}");
    }

    #[test]
    fn native_segment_event_is_a_full_replacement() {
        // Shape emitted by sglang-omni MLX `RealtimeSession::Send` at
        // ef37d93f2e12189843402d06153cc347f355977d. No audio_start_ms.
        let raw = r#"{"type":"transcription.segment","event_id":"evt_ab","event_index":7,"segment_id":0,"text":"今天通付","is_final":false}"#;
        let value: serde_json::Value = serde_json::from_str(raw).unwrap();
        assert_eq!(value["type"], "transcription.segment");
        assert_eq!(value["segment_id"], 0);
        assert_eq!(value["text"], "今天通付");
        assert_eq!(value["is_final"], false);
        assert!(value.get("audio_start_ms").is_none());
        let hyp = Hypothesis {
            region_start_ms: 0,
            region_end_ms: None,
            text: value["text"].as_str().unwrap().to_string(),
            is_final: value["is_final"].as_bool().unwrap(),
            model: "qwen3-asr".into(),
            decode_ms: 0,
        };
        assert_eq!(hyp.text, "今天通付");
        assert!(!hyp.is_final);
    }

    struct ScriptedStream {
        next: Option<Hypothesis>,
    }

    #[async_trait]
    impl AsrStream for ScriptedStream {
        async fn push(&mut self, frame: &[i16], _t0_ms: u64) -> Result<(), BackendError> {
            assert!(!frame.is_empty());
            Ok(())
        }
        async fn poll(&mut self) -> Result<Option<Hypothesis>, BackendError> {
            Ok(self.next.take())
        }
        fn update_hotwords(&mut self, delta: &HotwordDelta) {
            assert!(delta.add.is_empty());
        }
        async fn cancel(&mut self) {
            self.next = None;
        }
    }

    #[test]
    fn asr_stream_is_object_safe() {
        let mut stream: Box<dyn AsrStream> = Box::new(ScriptedStream {
            next: Some(Hypothesis {
                region_start_ms: 0,
                region_end_ms: None,
                text: "你好".into(),
                is_final: false,
                model: "script".into(),
                decode_ms: 0,
            }),
        });
        block_on(stream.push(&[0, 1, 2], 0)).unwrap();
        let hyp = block_on(stream.poll()).unwrap().unwrap();
        assert_eq!(hyp.text, "你好");
        block_on(stream.cancel());
        assert!(block_on(stream.poll()).unwrap().is_none());
    }
}
