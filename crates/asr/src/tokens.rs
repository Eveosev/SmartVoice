//! Map whisper token probabilities onto character spans of `Transcript.text`.
//!
//! Special tokens (`[…]`, `<…>`) are skipped. Alignment is a forward search so
//! a missing token cannot shift the rest of the transcript.

use crate::TokenConf;

pub fn is_special_token(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    (trimmed.starts_with('[') && trimmed.ends_with(']'))
        || (trimmed.starts_with('<') && trimmed.ends_with('>'))
}

/// `tokens` are raw whisper pieces (often with a leading space) plus probability.
/// Offsets are Unicode scalar indexes into `text`.
pub fn align_token_confidences(text: &str, tokens: &[(String, f32)]) -> Vec<TokenConf> {
    let chars: Vec<char> = text.chars().collect();
    let mut cursor = 0usize;
    let mut out = Vec::new();
    for (raw, prob) in tokens {
        if is_special_token(raw) {
            continue;
        }
        let needle = raw.trim();
        if needle.is_empty() || is_special_token(needle) {
            continue;
        }
        let rest: String = chars[cursor..].iter().collect();
        let Some(rel) = rest.find(needle) else {
            continue;
        };
        let start = cursor + rest[..rel].chars().count();
        let len = needle.chars().count();
        let end = start + len;
        out.push(TokenConf {
            text: needle.to_string(),
            prob: prob.clamp(0.0, 1.0),
            start,
            end,
        });
        cursor = end;
    }
    out
}

/// Mean probability of tokens that overlap `[start, end)`.
pub fn span_confidence(tokens: &[TokenConf], start: usize, end: usize) -> Option<f32> {
    if end <= start {
        return None;
    }
    let mut sum = 0.0f32;
    let mut n = 0u32;
    for token in tokens {
        if token.end <= start || token.start >= end {
            continue;
        }
        sum += token.prob;
        n += 1;
    }
    if n == 0 {
        None
    } else {
        Some(sum / n as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligns_synthetic_confidences_onto_chars() {
        let text = "去通富微电开会";
        let tokens = vec![
            ("去".into(), 0.95),
            (" 通富".into(), 0.4),
            ("微电".into(), 0.35),
            ("[_TT_0]".into(), 0.01),
            ("开会".into(), 0.9),
        ];
        let aligned = align_token_confidences(text, &tokens);
        assert_eq!(aligned.len(), 4);
        assert_eq!(aligned[1].text, "通富");
        assert_eq!(aligned[1].start, 1);
        assert_eq!(aligned[1].end, 3);
        assert!((aligned[1].prob - 0.4).abs() < 1e-6);
        let conf = span_confidence(&aligned, 1, 5).unwrap();
        // 通富 0.4 and 微电 0.35
        assert!((conf - 0.375).abs() < 1e-4);
        assert!(span_confidence(&aligned, 1, 3).unwrap() < 0.5);
    }

    #[test]
    fn skips_special_and_unmatched_tokens() {
        let aligned =
            align_token_confidences("hello", &[("<|end|>".into(), 0.1), ("zzz".into(), 0.2)]);
        assert!(aligned.is_empty());
    }
}
