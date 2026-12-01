//! Toneless pinyin keys, confusable-syllable folding, English metaphone, and card identity keys.

use unicode_normalization::UnicodeNormalization;

/// Toneless pinyin, syllables separated by spaces. Latin-only surfaces return empty.
pub fn pinyin_key(surface: &str) -> String {
    let mut syllables = Vec::new();
    for ch in surface.chars() {
        let simp = simplify_char(ch);
        if let Some(py) = simp.to_pinyin() {
            let plain = py.plain().to_ascii_lowercase().replace('ü', "v");
            if !plain.is_empty() {
                syllables.push(plain);
            }
        }
    }
    syllables.join(" ")
}

/// Tone-bearing default reading from Unicode 17 Unihan kCantonese.
pub(crate) fn cantonese_key(surface: &str) -> Option<String> {
    use std::collections::HashMap;
    use std::sync::OnceLock;
    static READINGS: OnceLock<HashMap<char, &'static str>> = OnceLock::new();
    if surface.is_empty() || !surface.chars().all(is_han) {
        return None;
    }
    let readings = READINGS.get_or_init(|| {
        include_str!("../data/cantonese.tsv")
            .lines()
            .filter_map(|row| {
                let (ch, reading) = row.split_once('\t')?;
                Some((ch.chars().next()?, reading))
            })
            .collect()
    });
    let mut sounds = Vec::new();
    for ch in surface.chars() {
        sounds.push(*readings.get(&ch)?);
    }
    (sounds.len() >= 2).then(|| sounds.join(" "))
}

/// Fold confusable initials/finals. `zh/z`, `ch/c`, `sh/s`, `ang/an`, `eng/en`,
/// `ing/in`, plus optional `n/l` and `f/h` (both on by default).
pub fn normalize_confused(pinyin_key: &str) -> String {
    normalize_confused_with(pinyin_key, ConfusedNorm::default())
}

#[derive(Debug, Clone, Copy)]
pub struct ConfusedNorm {
    pub n_l: bool,
    pub f_h: bool,
}

impl Default for ConfusedNorm {
    fn default() -> Self {
        Self {
            n_l: true,
            f_h: true,
        }
    }
}

pub fn normalize_confused_with(pinyin_key: &str, opts: ConfusedNorm) -> String {
    pinyin_key
        .split_whitespace()
        .map(|syl| normalize_syllable(syl, opts))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn normalize_syllable(raw: &str, opts: ConfusedNorm) -> String {
    let mut s = raw.to_ascii_lowercase();
    if let Some(rest) = s.strip_prefix("zh") {
        s = format!("z{rest}");
    } else if let Some(rest) = s.strip_prefix("ch") {
        s = format!("c{rest}");
    } else if let Some(rest) = s.strip_prefix("sh") {
        s = format!("s{rest}");
    }
    if let Some(rest) = s.strip_suffix("ang") {
        s = format!("{rest}an");
    } else if let Some(rest) = s.strip_suffix("eng") {
        s = format!("{rest}en");
    } else if let Some(rest) = s.strip_suffix("ing") {
        s = format!("{rest}in");
    }
    if opts.n_l && s.starts_with('n') {
        s.replace_range(0..1, "l");
    }
    if opts.f_h && s.starts_with('f') {
        s.replace_range(0..1, "h");
    }
    s
}

/// Primary metaphone code for a Latin surface. `None` when the surface is not English.
pub fn metaphone_key(surface: &str) -> Option<String> {
    let latin: String = surface
        .chars()
        .filter(|c| c.is_ascii_alphabetic())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if latin.len() < 2 {
        return None;
    }
    let has_han = surface.chars().any(is_han);
    let has_latin = surface.chars().any(|c| c.is_ascii_alphabetic());
    if has_han && !has_latin {
        return None;
    }
    // Mixed strings still expose the Latin run (e.g. an English alias beside Han).
    if !has_latin {
        return None;
    }
    let code = double_metaphone_primary(&latin);
    if code.is_empty() {
        None
    } else {
        Some(code)
    }
}

/// Identity key for card names and surfaces.
///
/// NFKC, trim, collapse whitespace, Unicode lowercase (so Latin is case-insensitive),
/// then traditional-to-simplified when zhconv can convert the string.
pub fn normalize_card_key(raw: &str) -> String {
    let nfkc: String = raw.nfkc().collect();
    let simplified = zhconv::zhconv(&nfkc, zhconv::Variant::ZhHans);
    collapse_whitespace(&simplified.to_lowercase())
}

/// Trim and collapse whitespace after NFKC, keeping case and script for display.
pub fn tidy_surface(raw: &str) -> String {
    let nfkc: String = raw.nfkc().collect();
    collapse_whitespace(nfkc.trim())
}

fn collapse_whitespace(raw: &str) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for ch in raw.trim().chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    out
}

pub fn is_han(c: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&c) || ('\u{3400}'..='\u{4dbf}').contains(&c)
}

pub fn simplify_char(ch: char) -> char {
    let raw = ch.to_string();
    let converted = zhconv::zhconv(&raw, zhconv::Variant::ZhHans);
    let mut chars = converted.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => c,
        _ => ch,
    }
}

/// Compact primary Double Metaphone (max 8 codes). Stable for hotword English names.
pub fn double_metaphone_primary(word: &str) -> String {
    let w: Vec<char> = word
        .chars()
        .filter(|c| c.is_ascii_alphabetic())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if w.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    let mut i = 0;
    if w.len() >= 2 {
        let pre = (w[0], w[1]);
        if matches!(
            pre,
            ('k', 'n') | ('g', 'n') | ('p', 'n') | ('a', 'e') | ('w', 'r')
        ) {
            i = 1;
        }
    }
    while i < w.len() && out.len() < 8 {
        let c = w[i];
        let next = w.get(i + 1).copied();
        let next2 = w.get(i + 2).copied();
        match c {
            'a' | 'e' | 'i' | 'o' | 'u' | 'y' => {
                if i == 0 {
                    out.push('A');
                }
                i += 1;
            }
            'b' => {
                out.push('P');
                i += if next == Some('b') { 2 } else { 1 };
            }
            'c' => {
                if next == Some('h') {
                    out.push('X');
                    i += 2;
                } else if matches!(next, Some('e') | Some('i') | Some('y')) {
                    out.push('S');
                    i += 1;
                } else {
                    out.push('K');
                    i += if next == Some('c') { 2 } else { 1 };
                }
            }
            'd' => {
                if next == Some('g') && matches!(next2, Some('e') | Some('i') | Some('y')) {
                    out.push('J');
                    i += 2;
                } else {
                    out.push('T');
                    i += if next == Some('d') { 2 } else { 1 };
                }
            }
            'f' => {
                out.push('F');
                i += if next == Some('f') { 2 } else { 1 };
            }
            'g' => {
                if next == Some('h') {
                    i += 2;
                } else if matches!(next, Some('e') | Some('i') | Some('y')) {
                    out.push('J');
                    i += 1;
                } else {
                    out.push('K');
                    i += if next == Some('g') { 2 } else { 1 };
                }
            }
            'h' => {
                let prev_vowel = i == 0 || matches!(w[i - 1], 'a' | 'e' | 'i' | 'o' | 'u');
                let next_vowel = matches!(
                    next,
                    Some('a') | Some('e') | Some('i') | Some('o') | Some('u')
                );
                if prev_vowel && next_vowel {
                    out.push('H');
                }
                i += 1;
            }
            'j' => {
                out.push('J');
                i += if next == Some('j') { 2 } else { 1 };
            }
            'k' => {
                out.push('K');
                i += if next == Some('k') { 2 } else { 1 };
            }
            'l' => {
                out.push('L');
                i += if next == Some('l') { 2 } else { 1 };
            }
            'm' => {
                out.push('M');
                i += if next == Some('m') { 2 } else { 1 };
            }
            'n' => {
                out.push('N');
                i += if next == Some('n') { 2 } else { 1 };
            }
            'p' => {
                if next == Some('h') {
                    out.push('F');
                    i += 2;
                } else {
                    out.push('P');
                    i += if next == Some('p') { 2 } else { 1 };
                }
            }
            'q' => {
                out.push('K');
                i += 1;
            }
            'r' => {
                out.push('R');
                i += if next == Some('r') { 2 } else { 1 };
            }
            's' => {
                if next == Some('h') {
                    out.push('X');
                    i += 2;
                } else if next == Some('i') && next2 == Some('o') {
                    out.push('X');
                    i += 3;
                } else {
                    out.push('S');
                    i += if next == Some('s') { 2 } else { 1 };
                }
            }
            't' => {
                if next == Some('h') {
                    out.push('0');
                    i += 2;
                } else if next == Some('i') && matches!(next2, Some('a') | Some('o')) {
                    out.push('X');
                    i += 3;
                } else {
                    out.push('T');
                    i += if next == Some('t') { 2 } else { 1 };
                }
            }
            'v' => {
                out.push('F');
                i += 1;
            }
            'w' => {
                if matches!(
                    next,
                    Some('a') | Some('e') | Some('i') | Some('o') | Some('u')
                ) {
                    out.push('A');
                }
                i += 1;
            }
            'x' => {
                out.push('K');
                if out.len() < 8 {
                    out.push('S');
                }
                i += 1;
            }
            'z' => {
                out.push('S');
                i += 1;
            }
            _ => i += 1,
        }
    }
    out
}

use pinyin::ToPinyin;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tongfu_pinyin_is_toneless() {
        assert_eq!(pinyin_key("通富微电"), "tong fu wei dian");
        assert_eq!(pinyin_key("通付微电"), "tong fu wei dian");
        assert_eq!(pinyin_key("通富"), "tong fu");
        assert!(pinyin_key("PilotDeck").is_empty());
        assert!(pinyin_key("TFME").is_empty());
    }

    #[test]
    fn confusable_classes_merge() {
        assert_eq!(normalize_confused("zhong"), normalize_confused("zong"));
        assert_eq!(normalize_confused("dian"), normalize_confused("diang"));
        assert_eq!(normalize_confused("zhang"), normalize_confused("zhan"));
        assert_eq!(normalize_confused("ni"), normalize_confused("li"));
        assert_eq!(normalize_confused("fei"), normalize_confused("hei"));
        assert_eq!(
            normalize_confused("tong fu wei dian"),
            normalize_confused("tong fu wei dian")
        );
        let off = ConfusedNorm {
            n_l: false,
            f_h: false,
        };
        assert_ne!(
            normalize_confused_with("ni", off),
            normalize_confused_with("li", off)
        );
    }

    #[test]
    fn card_key_folds_case_width_space_and_traditional() {
        assert_eq!(
            normalize_card_key("  PilotDeck "),
            normalize_card_key("pilotdeck")
        );
        assert_eq!(
            normalize_card_key("PILOTDECK"),
            normalize_card_key("PilotDeck")
        );
        assert_eq!(
            normalize_card_key("通富  微电"),
            normalize_card_key("  通富 微电  ")
        );
        assert_eq!(
            normalize_card_key("ＰilotDeck"),
            normalize_card_key("pilotdeck")
        );
        assert_eq!(normalize_card_key("電腦"), normalize_card_key("电脑"));
        assert_eq!(tidy_surface("  PilotDeck  "), "PilotDeck");
        assert!(normalize_card_key("   ").is_empty());
    }

    #[test]
    fn english_metaphone_optional() {
        assert!(metaphone_key("通富微电").is_none());
        let pilot = metaphone_key("PilotDeck").unwrap();
        let typo = metaphone_key("PiletDeck").unwrap();
        assert_eq!(pilot, typo);
        assert!(metaphone_key("TFME").is_some());
        assert_eq!(pilot, double_metaphone_primary("pilotdeck"));
    }
}
