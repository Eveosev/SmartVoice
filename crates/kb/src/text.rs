//! Normalization (match space) and character-offset rewrite.

use serde::{Deserialize, Serialize};

use crate::pinyin::simplify_char;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RewriteOp {
    pub start: usize,
    pub end: usize,
    pub replacement: String,
    pub card_id: String,
    pub score: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RewritePlan {
    pub ops: Vec<RewriteOp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlignMap {
    pub norm_i: usize,
    pub raw_start: usize,
    pub raw_end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedText {
    pub norm: String,
    pub align: Vec<AlignMap>,
}

pub fn normalize_text(raw: &str) -> NormalizedText {
    let mut norm = String::new();
    let mut align: Vec<AlignMap> = Vec::new();
    for (raw_i, ch) in raw.chars().enumerate() {
        let folded = to_halfwidth(ch);
        let mut c = simplify_char(folded);
        if c.is_ascii() {
            c = c.to_ascii_lowercase();
        }
        if c == '\t' || c == '\u{a0}' {
            c = ' ';
        }
        if c == ' ' && norm.ends_with(' ') {
            align.last_mut().unwrap().raw_end = raw_i + 1;
            continue;
        }
        let norm_i = align.len();
        norm.push(c);
        align.push(AlignMap {
            norm_i,
            raw_start: raw_i,
            raw_end: raw_i + 1,
        });
    }
    NormalizedText { norm, align }
}

fn to_halfwidth(ch: char) -> char {
    match ch {
        '\u{3000}' => ' ',
        c if ('\u{FF01}'..='\u{FF5E}').contains(&c) => {
            char::from_u32(c as u32 - 0xFEE0).unwrap_or(c)
        }
        c => c,
    }
}

pub fn norm_span_to_raw(align: &[AlignMap], start: usize, end: usize) -> Option<(usize, usize)> {
    if start >= end || start >= align.len() {
        return None;
    }
    let end = end.min(align.len());
    Some((align[start].raw_start, align[end - 1].raw_end))
}

/// Apply rewrite ops by character offset, right to left, so earlier spans stay valid.
pub fn apply_rewrite(text: &str, plan: &RewritePlan) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    let mut ops = plan.ops.clone();
    ops.sort_by(|a, b| b.start.cmp(&a.start).then(b.end.cmp(&a.end)));
    for op in ops {
        if op.start <= op.end && op.end <= chars.len() {
            let replacement: Vec<char> = op.replacement.chars().collect();
            chars.splice(op.start..op.end, replacement);
        }
    }
    chars.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_offsets_expand_and_keep_english_case() {
        let text = "联系通富。打开PilotDeck";
        let plan = RewritePlan {
            ops: vec![
                RewriteOp {
                    start: 2,
                    end: 4,
                    replacement: "通富微电".into(),
                    card_id: "tf".into(),
                    score: 0.95,
                },
                RewriteOp {
                    start: 7,
                    end: 16,
                    replacement: "PilotDeck".into(),
                    card_id: "pd".into(),
                    score: 0.95,
                },
            ],
        };
        let norm = normalize_text(text);
        assert_eq!(norm.norm, "联系通富。打开pilotdeck");
        let out = apply_rewrite(text, &plan);
        assert!(out.contains("通富微电"));
        assert!(out.contains("PilotDeck"));
        assert!(!out.contains("通富。"));
    }

    #[test]
    fn fullwidth_folds_without_shifting_later_chars() {
        let norm = normalize_text("ＡＢＣ通");
        assert_eq!(norm.norm, "abc通");
        assert_eq!(norm.align.len(), 4);
        assert_eq!(norm.align[3].raw_start, 3);
    }
}
