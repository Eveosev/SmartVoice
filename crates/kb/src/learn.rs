//! History-edit learning. Two identical `(wrong, right)` pairs become a misrecognition.
//! No OS-level edit watching.

use serde::{Deserialize, Serialize};

use crate::card::EntityCard;

pub const LEARN_THRESHOLD: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Correction {
    pub wrong: String,
    pub right: String,
    pub history_id: Option<String>,
    pub accepted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorrectionEvent {
    pub id: Option<i64>,
    pub history_id: String,
    pub wrong: String,
    pub right: String,
    pub card_id: Option<String>,
    pub app: Option<String>,
    pub project_id: Option<String>,
    pub created_at: i64,
    pub status: String,
}

#[derive(Debug, Default)]
pub struct AutoLearn {
    pending: Vec<Correction>,
}

impl AutoLearn {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn suggest_from_edit(&mut self, original: &str, edited: &str) -> Option<Correction> {
        let pairs = diff_pairs(original, edited, &[]);
        let (wrong, right) = pairs.into_iter().next()?;
        let c = Correction {
            wrong,
            right,
            history_id: None,
            accepted: false,
        };
        self.pending.push(c.clone());
        Some(c)
    }

    pub fn from_edit(original: &str, edited: &str, cards: &[EntityCard]) -> Vec<(String, String)> {
        diff_pairs(original, edited, cards)
    }

    pub fn pending(&self) -> &[Correction] {
        &self.pending
    }
}

/// Anchor a single corrected term to the unchanged surrounding text. An ASR
/// spelling can contain several tokens even when the corrected term is one word.
pub fn diff_pairs(before: &str, after: &str, cards: &[EntityCard]) -> Vec<(String, String)> {
    if before == after {
        return Vec::new();
    }
    let mut anchored = Vec::new();
    for surface in cards
        .iter()
        .flat_map(EntityCard::surfaces)
        .filter(|s| !s.is_empty())
    {
        for (start, _) in after.match_indices(surface) {
            let Some(wrong) = before
                .strip_prefix(&after[..start])
                .and_then(|tail| tail.strip_suffix(&after[start + surface.len()..]))
            else {
                continue;
            };
            let wrong = wrong.trim_matches(|ch: char| {
                ch.is_whitespace()
                    || matches!(ch, '。' | '！' | '？' | ',' | '，' | '!' | '?' | '.')
            });

            if wrong != surface && plausible_term(wrong, surface) {
                anchored.push((wrong.to_owned(), surface.to_owned()));
            }
        }
    }
    anchored.sort();
    anchored.dedup();
    // A short alias within the corrected full name describes the same edit.
    if let Some((wrong, right)) = anchored.iter().max_by_key(|(_, r)| r.len()) {
        if anchored
            .iter()
            .all(|(w, r)| wrong.contains(w.as_str()) && right.contains(r.as_str()))
        {
            return vec![(wrong.clone(), right.clone())];
        }
    }
    coalesced_token_diff(before, after)
        .into_iter()
        .map(|(w, r)| (w.trim().to_owned(), r.trim().to_owned()))
        .filter(|(w, r)| w != r && plausible_term(w, r) && r.chars().any(char::is_alphanumeric))
        .collect()
}

fn plausible_term(wrong: &str, right: &str) -> bool {
    wrong.chars().any(char::is_alphanumeric)
        && !wrong.contains(['\n', '。', '！', '？', '!', '?'])
        && wrong.chars().count() <= 3 * right.chars().count().max(2)
}

#[derive(Clone, PartialEq, Eq)]
enum Tok {
    Word(String),
    Han(char),
    Sep(char),
}

fn tokenize(s: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let flush = |buf: &mut String, out: &mut Vec<Tok>| {
        if !buf.is_empty() {
            out.push(Tok::Word(std::mem::take(buf)));
        }
    };
    for ch in s.chars() {
        if crate::pinyin::is_han(ch) {
            flush(&mut buf, &mut out);
            out.push(Tok::Han(ch));
        } else if ch.is_ascii_alphanumeric() || ch == '\'' {
            buf.push(ch);
        } else {
            flush(&mut buf, &mut out);
            out.push(Tok::Sep(ch));
        }
    }
    flush(&mut buf, &mut out);
    out
}

fn tok_text(toks: &[Tok]) -> String {
    let mut s = String::new();
    for (i, t) in toks.iter().enumerate() {
        match t {
            Tok::Word(w) => {
                if i > 0 && matches!(toks.get(i - 1), Some(Tok::Word(_))) {
                    s.push(' ');
                }
                s.push_str(w);
            }
            Tok::Han(c) => s.push(*c),
            Tok::Sep(ch) => s.push(*ch),
        }
    }
    s
}

fn coalesced_token_diff(before: &str, after: &str) -> Vec<(String, String)> {
    let a = tokenize(before);
    let b = tokenize(after);
    let n = a.len();
    let m = b.len();
    if n * m > 250_000 {
        return Vec::new();
    }
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for (i, row) in dp.iter_mut().enumerate() {
        row[0] = i as u32;
    }
    for (j, cell) in dp[0].iter_mut().enumerate() {
        *cell = j as u32;
    }
    for i in 1..=n {
        for j in 1..=m {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            dp[i][j] = (dp[i - 1][j] + 1)
                .min(dp[i][j - 1] + 1)
                .min(dp[i - 1][j - 1] + cost);
        }
    }
    let mut ops: Vec<(Vec<Tok>, Vec<Tok>)> = Vec::new();
    let mut i = n;
    let mut j = m;
    let mut wrong = Vec::new();
    let mut right = Vec::new();
    let flush =
        |wrong: &mut Vec<Tok>, right: &mut Vec<Tok>, ops: &mut Vec<(Vec<Tok>, Vec<Tok>)>| {
            if !wrong.is_empty() || !right.is_empty() {
                wrong.reverse();
                right.reverse();
                ops.push((std::mem::take(wrong), std::mem::take(right)));
            }
        };
    while i > 0 || j > 0 {
        if i > 0 && j > 0 && a[i - 1] == b[j - 1] && dp[i][j] == dp[i - 1][j - 1] {
            flush(&mut wrong, &mut right, &mut ops);
            i -= 1;
            j -= 1;
        } else if i > 0 && j > 0 && dp[i][j] == dp[i - 1][j - 1] + 1 {
            wrong.push(a[i - 1].clone());
            right.push(b[j - 1].clone());
            i -= 1;
            j -= 1;
        } else if i > 0 && dp[i][j] == dp[i - 1][j] + 1 {
            wrong.push(a[i - 1].clone());
            i -= 1;
        } else if j > 0 {
            right.push(b[j - 1].clone());
            j -= 1;
        } else {
            break;
        }
    }
    flush(&mut wrong, &mut right, &mut ops);
    ops.reverse();
    ops.into_iter()
        .map(|(w, r)| (tok_text(&w), tok_text(&r)))
        .filter(|(w, r)| !w.is_empty() && !r.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::EntityAlias;

    fn tf() -> EntityCard {
        let mut card = EntityCard::new("tf", "通富微电");
        card.aliases = vec![EntityAlias::new("通富", "alias", "manual")];
        card
    }

    #[test]
    fn anchored_diff_spans_the_entity() {
        let pairs = diff_pairs("明天和通付微电开会", "明天和通富微电开会", &[tf()]);
        assert_eq!(pairs, vec![("通付微电".into(), "通富微电".into())]);
    }

    #[test]
    fn latin_word_diff() {
        let pairs = diff_pairs("open PiletDeck now", "open PilotDeck now", &[]);
        assert!(
            pairs
                .iter()
                .any(|(w, r)| w == "PiletDeck" && r == "PilotDeck"),
            "{pairs:?}"
        );
    }
}
