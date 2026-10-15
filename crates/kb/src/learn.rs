//! History-edit learning. Two identical `(wrong, right)` pairs become a misrecognition.
//! No OS-level edit watching.

use serde::{Deserialize, Serialize};

use crate::card::EntityCard;
use crate::pinyin::{normalize_confused, pinyin_key};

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

/// Word-level pairs. Card names in `after` anchor a pinyin-similar window in `before`.
/// Otherwise consecutive changed tokens (Latin words, CJK characters) coalesce into one span.
pub fn diff_pairs(before: &str, after: &str, cards: &[EntityCard]) -> Vec<(String, String)> {
    if before == after {
        return Vec::new();
    }
    let mut pairs = anchored_pairs(before, after, cards);
    if pairs.is_empty() {
        pairs = coalesced_token_diff(before, after);
    }
    pairs
        .into_iter()
        .filter(|(w, r)| !w.is_empty() && !r.is_empty() && w != r)
        .collect()
}

fn anchored_pairs(before: &str, after: &str, cards: &[EntityCard]) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    let before_chars: Vec<char> = before.chars().collect();
    for card in cards {
        if !after.contains(&card.name) || before.contains(&card.name) {
            continue;
        }
        let n = card.name.chars().count();
        if n < 2 || before_chars.len() < n {
            continue;
        }
        let target = normalize_confused(&pinyin_key(&card.name));
        if target.is_empty() {
            // Latin name: look for a metaphone or case-insensitive window of the same length.
            if let Some(wrong) = best_latin_window(before, &card.name) {
                pairs.push((wrong, card.name.clone()));
            }
            continue;
        }
        let mut best: Option<(f32, String)> = None;
        for i in 0..=before_chars.len().saturating_sub(n) {
            let window: String = before_chars[i..i + n].iter().collect();
            if !window.chars().any(crate::pinyin::is_han) {
                continue;
            }
            let key = normalize_confused(&pinyin_key(&window));
            if key.is_empty() {
                continue;
            }
            let sim = if key == target {
                1.0
            } else {
                syl_sim(&key, &target)
            };
            if sim + f32::EPSILON >= 0.75 && best.as_ref().map(|(s, _)| sim > *s).unwrap_or(true) {
                best = Some((sim, window));
            }
        }
        if let Some((_, wrong)) = best {
            pairs.push((wrong, card.name.clone()));
        }
    }
    pairs
}

fn syl_sim(a: &str, b: &str) -> f32 {
    let aa: Vec<&str> = a.split_whitespace().collect();
    let bb: Vec<&str> = b.split_whitespace().collect();
    if aa.len() != bb.len() || aa.is_empty() {
        return 0.0;
    }
    let dist = aa.iter().zip(bb.iter()).filter(|(x, y)| x != y).count();
    1.0 - dist as f32 / aa.len() as f32
}

fn best_latin_window(before: &str, name: &str) -> Option<String> {
    let want = name.to_ascii_lowercase();
    let chars: Vec<char> = before.chars().collect();
    let n = name.chars().count();
    if chars.len() < n {
        return None;
    }
    let mut best: Option<(usize, String)> = None;
    for i in 0..=chars.len() - n {
        let window: String = chars[i..i + n].iter().collect();
        if !window.chars().all(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        let dist = window
            .to_ascii_lowercase()
            .chars()
            .zip(want.chars())
            .filter(|(a, b)| a != b)
            .count();
        if dist > 0 && dist * 4 <= n && best.as_ref().map(|(d, _)| dist < *d).unwrap_or(true) {
            best = Some((dist, window));
        }
    }
    best.map(|(_, w)| w)
}

#[derive(Clone, PartialEq, Eq)]
enum Tok {
    Word(String),
    Han(char),
    Sep,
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
            out.push(Tok::Sep);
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
            Tok::Sep => {}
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
        return vec![(before.to_string(), after.to_string())];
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
