//! Dictation stream skeleton. No decoder is attached in M1-1.
//!
//! Release of a press with no confirmed speech discards the take. The same
//! rule is what `Engine::finish_dictation` applies to the energy gate.

use smartvoice_audio::VadEvent;
use smartvoice_backend::StreamMode;

use crate::CoreError;

/// A press shorter than this, with no confirmed speech, is "too short".
/// Any press with no confirmed speech is discarded either way.
pub const SHORT_PRESS_MS: u64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscardReason {
    TooShort,
    NoSpeech,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamPhase {
    Idle,
    Listening,
    Streaming,
    Finalizing,
    Discarded,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEnd {
    Discard(DiscardReason),
    Finalize,
}

/// Whisper non-speech tokens. Exact match after peeling brackets and punctuation.
/// A real sentence that merely contains one of these words is kept.
const HALLUCINATION_PHRASES: &[&str] = &[
    "谢谢观看",
    "感谢观看",
    "谢谢收看",
    "感谢收看",
    "请不吝点赞",
    "请不吝点赞订阅",
    "字幕",
    "咳嗽",
    "咳咳",
    "咳",
    "音乐",
    "掌声",
    "空白",
    "thanks for watching",
    "thank you for watching",
    "music",
    "applause",
    "cough",
    "blank_audio",
    "silence",
];

/// `true` when the text is only a known non-speech hallucination.
/// Empty text is not a hallucination here: the draft may not have produced a step yet.
/// A line that is wholly bracketed, or a subtitle / credit line, is not speech either.
pub fn is_hallucination_phrase(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if wholly_wrapped(trimmed) || music_only(trimmed) || is_credit_line(trimmed) {
        return true;
    }
    let peeled = peel_hallucination(trimmed);
    if peeled.is_empty() {
        return false;
    }
    if phrase_is_hallucination(&peeled) {
        return true;
    }
    let parts: Vec<&str> = peeled
        .split(|c: char| c.is_whitespace() || matches!(c, '，' | ',' | '、' | '/' | '|'))
        .filter(|part| !part.is_empty())
        .collect();
    parts.len() > 1 && parts.iter().copied().all(phrase_is_hallucination)
}

/// Final-pass text that must not be pasted or stored.
///
/// Empty, a known hallucination (including 咳 / 咳咳), or a single peeled
/// character. Live previews stay on [`is_hallucination_phrase`]: a partial
/// 「好」 must not throw away a real take.
pub fn is_no_speech_final(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || is_hallucination_phrase(trimmed) {
        return true;
    }
    peel_hallucination(trimmed).chars().count() <= 1
}

fn is_credit_line(text: &str) -> bool {
    let peeled = peel_hallucination(text);
    if peeled.is_empty() {
        return false;
    }
    peeled == "字幕"
        || peeled.starts_with("字幕:")
        || peeled.starts_with("字幕：")
        || peeled.starts_with("字幕由")
        || peeled.starts_with("字幕 ")
        || peeled.contains("amara")
        || peeled.contains("subtitles by")
        || peeled.contains("subtitle by")
}

fn wholly_wrapped(text: &str) -> bool {
    let t = text.trim().trim_matches(is_outer_punct);
    let mut chars = t.chars();
    let Some(open) = chars.next() else {
        return false;
    };
    let Some(close) = closer_of(open) else {
        return false;
    };
    if !t.ends_with(close) {
        return false;
    }
    let last = t.chars().count();
    let mut depth = 0i32;
    let mut closed_at_end = false;
    for (i, c) in t.chars().enumerate() {
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth < 0 {
                return false;
            }
            if depth == 0 {
                closed_at_end = i + 1 == last;
                if !closed_at_end {
                    return false;
                }
            }
        }
    }
    closed_at_end && depth == 0
}

fn closer_of(open: char) -> Option<char> {
    Some(match open {
        '(' => ')',
        '[' => ']',
        '（' => '）',
        '【' => '】',
        '<' => '>',
        '《' => '》',
        _ => return None,
    })
}

fn music_only(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return false;
    }
    let mut notes = 0u32;
    for c in t.chars() {
        if matches!(c, '♪' | '♫' | '🎵' | '🎶') {
            notes += 1;
            continue;
        }
        if c.is_whitespace()
            || is_outer_punct(c)
            || closer_of(c).is_some()
            || matches!(c, ')' | ']' | '）' | '】' | '>' | '》')
        {
            continue;
        }
        return false;
    }
    notes > 0
}

fn is_outer_punct(c: char) -> bool {
    matches!(
        c,
        ' ' | '。'
            | '，'
            | ','
            | '.'
            | '!'
            | '！'
            | '?'
            | '？'
            | '、'
            | '…'
            | '"'
            | '“'
            | '”'
            | '\''
            | '~'
    )
}

fn phrase_is_hallucination(text: &str) -> bool {
    HALLUCINATION_PHRASES.contains(&text)
}

fn peel_hallucination(text: &str) -> String {
    let wrappers = [
        ' ', '。', '，', ',', '.', '!', '！', '?', '？', '、', '…', '"', '“', '”', '\'', '（',
        '）', '(', ')', '[', ']', '【', '】', '《', '》', '<', '>', '♪', '~',
    ];
    let mut s = text.trim().to_string();
    loop {
        let next = s
            .trim()
            .trim_matches(|c: char| wrappers.contains(&c))
            .trim()
            .to_string();
        if next.len() == s.len() {
            break;
        }
        s = next;
    }
    s.to_lowercase()
}

pub fn discard_reason(duration_ms: u64, saw_speech: bool) -> Option<DiscardReason> {
    if saw_speech {
        return None;
    }
    Some(if duration_ms < SHORT_PRESS_MS {
        DiscardReason::TooShort
    } else {
        DiscardReason::NoSpeech
    })
}

#[derive(Debug, Clone)]
pub struct StreamSession {
    phase: StreamPhase,
    mode: StreamMode,
    saw_speech: bool,
    elapsed_ms: u64,
}

impl StreamSession {
    pub fn new(mode: StreamMode) -> Self {
        Self {
            phase: StreamPhase::Idle,
            mode,
            saw_speech: false,
            elapsed_ms: 0,
        }
    }

    pub fn phase(&self) -> StreamPhase {
        self.phase
    }

    pub fn mode(&self) -> StreamMode {
        self.mode
    }

    pub fn start(&mut self) -> Result<(), CoreError> {
        if self.phase != StreamPhase::Idle {
            return Err(CoreError::AlreadyRecording);
        }
        self.phase = StreamPhase::Listening;
        self.saw_speech = false;
        self.elapsed_ms = 0;
        Ok(())
    }

    pub fn set_elapsed_ms(&mut self, elapsed_ms: u64) {
        self.elapsed_ms = elapsed_ms;
    }

    pub fn on_vad(&mut self, event: VadEvent) {
        if let VadEvent::SpeechStart { .. } = event {
            self.saw_speech = true;
            if self.phase == StreamPhase::Listening {
                self.phase = StreamPhase::Streaming;
            }
        }
    }

    /// Explicit overlay cancel. Does not write history; the caller must not paste.
    pub fn cancel(&mut self) -> bool {
        if matches!(self.phase, StreamPhase::Listening | StreamPhase::Streaming) {
            self.phase = StreamPhase::Cancelled;
            true
        } else {
            false
        }
    }

    pub fn release(&mut self) -> Result<SessionEnd, CoreError> {
        if !matches!(self.phase, StreamPhase::Listening | StreamPhase::Streaming) {
            return Err(CoreError::NotRecording);
        }
        if let Some(reason) = discard_reason(self.elapsed_ms, self.saw_speech) {
            self.phase = StreamPhase::Discarded;
            return Ok(SessionEnd::Discard(reason));
        }
        self.phase = StreamPhase::Finalizing;
        Ok(SessionEnd::Finalize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_and_short_press_are_discarded() {
        assert_eq!(discard_reason(120, false), Some(DiscardReason::TooShort));
        assert_eq!(discard_reason(2_000, false), Some(DiscardReason::NoSpeech));
        assert_eq!(discard_reason(120, true), None);
        assert_eq!(discard_reason(4_000, true), None);
    }

    #[test]
    fn cough_and_credit_hallucinations_are_not_speech() {
        assert!(is_hallucination_phrase("谢谢观看"));
        assert!(is_hallucination_phrase("  谢谢观看。 "));
        assert!(is_hallucination_phrase("(咳嗽)"));
        assert!(is_hallucination_phrase("（咳嗽）"));
        assert!(is_hallucination_phrase("咳"));
        assert!(is_hallucination_phrase("咳咳"));
        assert!(is_hallucination_phrase("咳。"));
        assert!(is_hallucination_phrase("[Music]"));
        assert!(is_hallucination_phrase("谢谢观看，咳嗽"));
        assert!(is_hallucination_phrase("(字幕:J Chong)"));
        assert!(is_hallucination_phrase("（字幕：J Chong）"));
        assert!(is_hallucination_phrase("字幕由 J Chong"));
        assert!(is_hallucination_phrase("subtitles by Someone"));
        assert!(is_hallucination_phrase("Amara.org"));
        assert!(is_hallucination_phrase("♪"));
        assert!(is_hallucination_phrase("♪ ♪"));
        assert!(!is_hallucination_phrase(""));
        assert!(!is_hallucination_phrase("明天开会"));
        assert!(!is_hallucination_phrase("谢谢观看，明天开会"));
        assert!(!is_hallucination_phrase("这个字幕有问题"));
        assert!(is_no_speech_final(""));
        assert!(is_no_speech_final("咳"));
        assert!(is_no_speech_final("啊"));
        assert!(is_no_speech_final("(字幕:J Chong)"));
        assert!(!is_no_speech_final("你好"));
        assert!(!is_no_speech_final("这个字幕有问题"));
        assert!(!is_hallucination_phrase("啊"));
    }

    #[test]
    fn session_waits_for_speech_then_finalizes() {
        let mut session = StreamSession::new(StreamMode::Native);
        session.start().unwrap();
        assert_eq!(session.phase(), StreamPhase::Listening);
        session.set_elapsed_ms(200);
        assert_eq!(
            session.release().unwrap(),
            SessionEnd::Discard(DiscardReason::TooShort)
        );

        let mut session = StreamSession::new(StreamMode::Rolling);
        session.start().unwrap();
        session.on_vad(VadEvent::SpeechStart { t_ms: 300 });
        assert_eq!(session.phase(), StreamPhase::Streaming);
        session.set_elapsed_ms(1_500);
        session.on_vad(VadEvent::SpeechEnd {
            t_ms: 1_400,
            pause_ms: 500,
            long_pause: false,
        });
        assert_eq!(session.release().unwrap(), SessionEnd::Finalize);
        assert_eq!(session.phase(), StreamPhase::Finalizing);
        assert!(!session.cancel());
    }

    #[test]
    fn cancel_from_the_overlay_does_not_finalize() {
        let mut session = StreamSession::new(StreamMode::Batch);
        session.start().unwrap();
        session.on_vad(VadEvent::SpeechStart { t_ms: 400 });
        assert!(session.cancel());
        assert_eq!(session.phase(), StreamPhase::Cancelled);
        assert!(session.release().is_err());
    }
}
