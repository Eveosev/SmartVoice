//! Aho-Corasick exact match, pinyin / metaphone fuzzy match, scoring, scheduling, tiers.

use std::collections::HashMap;
use std::sync::Arc;

use aho_corasick::AhoCorasick;
use serde::{Deserialize, Serialize};

use crate::card::{EntityAlias, EntityCard, PrivacyScope};
use crate::pinyin::{is_han, metaphone_key, normalize_confused, pinyin_key};
use crate::snapshot::ContextSnapshot;
use crate::text::{norm_span_to_raw, normalize_text, NormalizedText, RewriteOp, RewritePlan};

pub const AMB_EPS: f32 = 0.1;
pub const FUZZY_MIN: f32 = 0.75;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchKind {
    ExactName,
    ExactAlias,
    ExactMisrec,
    WordShape,
    MarkedWordShape,
    SpelledInitials,
    Pinyin,
    Cantonese,
    Metaphone,
}

impl MatchKind {
    pub fn is_exact(self) -> bool {
        matches!(self, Self::ExactName | Self::ExactAlias | Self::ExactMisrec)
    }

    pub fn base_score(self) -> f32 {
        match self {
            Self::ExactMisrec => 0.95,
            Self::ExactName | Self::ExactAlias => 1.0,
            Self::WordShape | Self::MarkedWordShape | Self::SpelledInitials => 0.99,
            Self::Cantonese | Self::Pinyin | Self::Metaphone => 0.0,
        }
    }

    pub(crate) fn rank(self) -> u8 {
        match self {
            Self::ExactName => 7,
            Self::ExactAlias => 6,
            Self::ExactMisrec => 5,
            Self::SpelledInitials | Self::MarkedWordShape => 4,
            Self::WordShape => 3,
            Self::Cantonese | Self::Pinyin => 2,
            Self::Metaphone => 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    High,
    Mid,
    Low,
}

impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Mid => "mid",
            Self::Low => "low",
        }
    }
}

impl Default for Tier {
    fn default() -> Self {
        Self::Low
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetrievalAction {
    Rewrite,
    Inject,
    Drop,
    Ambiguous,
}

impl RetrievalAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rewrite => "rewrite",
            Self::Inject => "inject",
            Self::Drop => "drop",
            Self::Ambiguous => "ambiguous",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchHit {
    pub card_id: String,
    pub surface: String,
    pub match_kind: MatchKind,
    pub match_score: f32,
    /// Character offsets into the original transcript.
    pub start: usize,
    pub end: usize,
    pub asr_conf: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScoredHit {
    pub card_id: String,
    pub surface: String,
    pub match_kind: MatchKind,
    pub match_score: f32,
    pub start: usize,
    pub end: usize,
    pub asr_conf: Option<f32>,
    pub score: f32,
    pub ctx_score: f32,
    pub kept: bool,
    pub ambiguous: bool,
    pub tier: Tier,
}

impl ScoredHit {
    fn from_match(hit: MatchHit, score: f32, ctx_score: f32) -> Self {
        Self {
            card_id: hit.card_id,
            surface: hit.surface,
            match_kind: hit.match_kind,
            match_score: hit.match_score,
            start: hit.start,
            end: hit.end,
            asr_conf: hit.asr_conf,
            score,
            ctx_score,
            kept: false,
            ambiguous: false,
            tier: Tier::Low,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ScoreWeights {
    pub w_m: f32,
    pub w_c: f32,
    pub w_f: f32,
    pub w_a: f32,
    pub w_l: f32,
}

impl Default for ScoreWeights {
    fn default() -> Self {
        Self {
            w_m: 0.55,
            w_c: 0.20,
            w_f: 0.10,
            w_a: 0.10,
            w_l: 0.15,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct TierConfig {
    pub high: f32,
    pub mid: f32,
    pub inject_n: usize,
    pub cloud_llm: bool,
}

impl Default for TierConfig {
    fn default() -> Self {
        Self {
            high: 0.9,
            mid: 0.75,
            inject_n: 5,
            cloud_llm: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct TokenConf {
    pub start: usize,
    pub end: usize,
    pub conf: f32,
}

#[derive(Debug, Clone, Default)]
pub struct CardStats {
    pub hits: u32,
    pub rejects: u32,
}

impl CardStats {
    pub fn effective_hits(&self) -> u32 {
        self.hits.saturating_sub(self.rejects)
    }
}

#[derive(Debug, Clone)]
struct SurfacePat {
    card_id: String,
    surface: String,
    kind: MatchKind,
    norm: String,
}

#[derive(Debug, Clone)]
struct InvEntry {
    card_id: String,
    surface: String,
    syllables: Vec<String>,
}

/// In-memory automaton + inverted indexes. Not serialized.
pub struct MatcherIndex {
    ac: Option<AhoCorasick>,
    patterns: Vec<SurfacePat>,
    cantonese: HashMap<String, Vec<usize>>,
    pinyin_exact: HashMap<String, Vec<InvEntry>>,
    /// syllable → entries that contain it (fuzzy candidate generator).
    pinyin_syl: HashMap<String, Vec<usize>>,
    pinyin_entries: Vec<InvEntry>,
    meta_exact: HashMap<String, Vec<InvEntry>>,
}

impl MatcherIndex {
    pub fn build(cards: &[EntityCard]) -> Self {
        let mut patterns = Vec::new();
        let mut pinyin_exact: HashMap<String, Vec<InvEntry>> = HashMap::new();
        let mut pinyin_entries: Vec<InvEntry> = Vec::new();
        let mut meta_exact: HashMap<String, Vec<InvEntry>> = HashMap::new();

        for card in cards {
            push_surface(
                &mut patterns,
                &mut pinyin_exact,
                &mut pinyin_entries,
                &mut meta_exact,
                &card.id,
                &card.name,
                MatchKind::ExactName,
            );
            // An ASR may split a written identifier at its case changes or spell its capitals.
            for (norm, kind) in spoken_spellings(&card.name) {
                patterns.push(SurfacePat {
                    card_id: card.id.clone(),
                    surface: card.name.clone(),
                    norm,
                    kind,
                });
            }
            for alias in &card.aliases {
                let kind = if alias.is_misrecognition() {
                    MatchKind::ExactMisrec
                } else {
                    MatchKind::ExactAlias
                };
                push_surface(
                    &mut patterns,
                    &mut pinyin_exact,
                    &mut pinyin_entries,
                    &mut meta_exact,
                    &card.id,
                    &alias.surface,
                    kind,
                );
            }
        }

        let mut pinyin_syl: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, entry) in pinyin_entries.iter().enumerate() {
            let mut seen = Vec::new();
            for syl in &entry.syllables {
                if !seen.contains(syl) {
                    pinyin_syl.entry(syl.clone()).or_default().push(i);
                    seen.push(syl.clone());
                }
            }
        }

        let ac = if patterns.is_empty() {
            None
        } else {
            let needles: Vec<&str> = patterns.iter().map(|p| p.norm.as_str()).collect();
            AhoCorasick::new(needles).ok()
        };

        let mut cantonese: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, pattern) in patterns
            .iter()
            .enumerate()
            .filter(|(_, p)| p.kind.is_exact())
        {
            if let Some(key) = crate::pinyin::cantonese_key(&pattern.norm) {
                cantonese.entry(key).or_default().push(i);
            }
        }
        Self {
            cantonese,
            ac,
            patterns,
            pinyin_exact,
            pinyin_syl,
            pinyin_entries,
            meta_exact,
        }
    }
}

fn push_surface(
    patterns: &mut Vec<SurfacePat>,
    pinyin_exact: &mut HashMap<String, Vec<InvEntry>>,
    pinyin_entries: &mut Vec<InvEntry>,
    meta_exact: &mut HashMap<String, Vec<InvEntry>>,
    card_id: &str,
    surface: &str,
    kind: MatchKind,
) {
    let surface = surface.trim();
    if surface.chars().count() < 2 {
        return;
    }
    let norm = normalize_text(surface).norm;
    if norm.chars().count() >= 2
        && !patterns
            .iter()
            .any(|p| p.card_id == card_id && p.norm == norm && p.kind.is_exact())
    {
        patterns.push(SurfacePat {
            card_id: card_id.to_string(),
            surface: surface.to_string(),
            kind,
            norm,
        });
    }
    if let Some(key) = non_empty_pinyin(surface) {
        let folded = normalize_confused(&key);
        let syllables: Vec<String> = folded.split_whitespace().map(|s| s.to_string()).collect();
        if syllables.len() >= 2 {
            let entry = InvEntry {
                card_id: card_id.to_string(),
                surface: surface.to_string(),
                syllables: syllables.clone(),
            };
            pinyin_exact.entry(folded).or_default().push(entry.clone());
            pinyin_entries.push(entry);
        }
    }
    if let Some(code) = metaphone_key(surface) {
        meta_exact.entry(code).or_default().push(InvEntry {
            card_id: card_id.to_string(),
            surface: surface.to_string(),
            syllables: Vec::new(),
        });
    }
}

/// Generate only boundaries evidenced by the spelling supplied by the user.
fn spoken_spellings(name: &str) -> Vec<(String, MatchKind)> {
    if !name.bytes().all(|b| b.is_ascii_alphanumeric()) || name.len() < 2 {
        return Vec::new();
    }
    let chars = name.as_bytes();
    let mut words = Vec::new();
    let mut start = 0;
    for i in 1..chars.len() {
        let prev = chars[i - 1];
        let curr = chars[i];
        let next_lower = chars.get(i + 1).is_some_and(u8::is_ascii_lowercase);
        if (curr.is_ascii_uppercase() && (prev.is_ascii_lowercase() || next_lower))
            || (curr.is_ascii_digit() != prev.is_ascii_digit())
        {
            words.push(&name[start..i]);
            start = i;
        }
    }
    words.push(&name[start..]);
    let mut variants = Vec::new();
    if words.len() > 1 {
        variants.push((words.join(" ").to_ascii_lowercase(), MatchKind::WordShape));
    }
    if words
        .iter()
        .any(|w| w.len() >= 2 && w.bytes().all(|b| b.is_ascii_uppercase()))
    {
        let spelled = words
            .iter()
            .map(|w| {
                if w.bytes().all(|b| b.is_ascii_uppercase()) {
                    w.chars()
                        .map(|c| c.to_ascii_lowercase().to_string())
                        .collect::<Vec<_>>()
                        .join(" ")
                } else {
                    w.to_ascii_lowercase()
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        variants.push((spelled, MatchKind::SpelledInitials));
    }
    variants
}

fn identifier_char(c: char) -> bool {
    c == '_'
        || (!is_han(c) && c.is_alphanumeric())
        || unicode_normalization::char::is_combining_mark(c)
}

fn at_word_boundaries(before: &str, span: &str, after: &str) -> bool {
    let joined = |left: Option<char>, right: Option<char>| {
        left.is_some_and(identifier_char) && right.is_some_and(identifier_char)
    };
    !joined(before.chars().next_back(), span.chars().next())
        && !joined(span.chars().next_back(), after.chars().next())
}

fn non_empty_pinyin(surface: &str) -> Option<String> {
    let stored = surface
        .chars()
        .find(|c| is_han(*c))
        .map(|_| pinyin_key(surface))
        .filter(|k| !k.is_empty());
    stored
}

#[derive(Debug, Clone)]
pub struct Window {
    pub start: usize,
    pub end: usize,
    pub surface: String,
}

pub struct Matcher {
    index: Arc<MatcherIndex>,
    cards: HashMap<String, EntityCard>,
    stats: HashMap<String, CardStats>,
}

impl Matcher {
    pub fn new(cards: Vec<EntityCard>) -> Self {
        let index = Arc::new(MatcherIndex::build(&cards));
        Self::from_index(index, cards)
    }

    pub fn from_index(index: Arc<MatcherIndex>, cards: Vec<EntityCard>) -> Self {
        Self::from_parts(index, cards, HashMap::new())
    }

    pub fn from_parts(
        index: Arc<MatcherIndex>,
        cards: Vec<EntityCard>,
        stats: HashMap<String, CardStats>,
    ) -> Self {
        let cards = cards.into_iter().map(|c| (c.id.clone(), c)).collect();
        Self {
            index,
            cards,
            stats,
        }
    }

    pub fn cards(&self) -> impl Iterator<Item = &EntityCard> {
        self.cards.values()
    }

    pub fn card(&self, id: &str) -> Option<&EntityCard> {
        self.cards.get(id)
    }

    pub fn stats(&self) -> &HashMap<String, CardStats> {
        &self.stats
    }

    pub fn find_exact(&self, norm: &NormalizedText) -> Vec<MatchHit> {
        let Some(ac) = &self.index.ac else {
            return Vec::new();
        };
        let byte_to_char = byte_char_index(&norm.norm);
        let mut hits = Vec::new();
        for mat in ac.find_overlapping_iter(&norm.norm) {
            let pat = &self.index.patterns[mat.pattern().as_usize()];
            let start_b = mat.start();
            let end_b = mat.end();
            if start_b >= byte_to_char.len() || end_b > byte_to_char.len() {
                continue;
            }
            if !at_word_boundaries(
                &norm.norm[..start_b],
                &norm.norm[start_b..end_b],
                &norm.norm[end_b..],
            ) {
                continue;
            }
            let cs = byte_to_char[start_b];
            let ce = if end_b == norm.norm.len() {
                norm.align.len()
            } else {
                byte_to_char[end_b]
            };
            let Some((start, end)) = norm_span_to_raw(&norm.align, cs, ce) else {
                continue;
            };
            let Some(card) = self.card(&pat.card_id) else {
                continue;
            };
            let before = &norm.norm[..start_b];
            let after = &norm.norm[end_b..];
            let kind = if pat.kind == MatchKind::WordShape
                && ((before.ends_with('`') && after.starts_with('`'))
                    || card.project_tags.iter().any(|tag| {
                        let key = normalize_text(tag.trim()).norm;
                        key.chars().count() >= 2
                            && [before, after].iter().any(|part| {
                                part.match_indices(&key).any(|(i, _)| {
                                    at_word_boundaries(&part[..i], &key, &part[i + key.len()..])
                                })
                            })
                    })) {
                MatchKind::MarkedWordShape
            } else {
                pat.kind
            };
            hits.push(MatchHit {
                card_id: pat.card_id.clone(),
                surface: pat.surface.clone(),
                match_kind: kind,
                match_score: kind.base_score(),
                start,
                end,
                asr_conf: None,
            });
        }
        hits
    }

    pub fn find_fuzzy(&self, windows: &[Window]) -> Vec<MatchHit> {
        self.find_fuzzy_for_language(windows, None)
    }

    pub fn find_fuzzy_for_language(
        &self,
        windows: &[Window],
        language: Option<&str>,
    ) -> Vec<MatchHit> {
        let lang = language
            .unwrap_or("")
            .to_ascii_lowercase()
            .replace('_', "-");
        let cantonese = lang == "cantonese"
            || lang.starts_with("yue")
            || matches!(lang.as_str(), "zh-yue" | "zh-hk" | "zh-mo");
        let use_pinyin = lang.is_empty()
            || lang == "auto"
            || lang == "chinese"
            || lang == "mandarin"
            || lang.starts_with("zh")
            || lang.starts_with("cmn");
        let mut hits = Vec::new();
        for win in windows {
            if win.surface.chars().any(is_han) {
                if cantonese {
                    if let Some(entries) = crate::pinyin::cantonese_key(&win.surface)
                        .and_then(|k| self.index.cantonese.get(&k))
                    {
                        for &index in entries {
                            let p = &self.index.patterns[index];
                            self.push_fuzzy(
                                &mut hits,
                                win,
                                &p.card_id,
                                &p.surface,
                                MatchKind::Cantonese,
                                1.0,
                            );
                        }
                    }
                } else if use_pinyin {
                    self.fuzzy_pinyin(win, &mut hits);
                }
            } else if win.surface.chars().any(|c| c.is_ascii_alphabetic()) {
                self.fuzzy_meta(win, &mut hits);
            }
        }
        hits
    }

    fn fuzzy_pinyin(&self, win: &Window, hits: &mut Vec<MatchHit>) {
        let key = pinyin_key(&win.surface);
        if key.is_empty() {
            return;
        }
        let folded = normalize_confused(&key);
        let syllables: Vec<String> = folded.split_whitespace().map(|s| s.to_string()).collect();
        if syllables.len() < 2 {
            return;
        }
        if let Some(entries) = self.index.pinyin_exact.get(&folded) {
            for entry in entries {
                self.push_fuzzy(
                    hits,
                    win,
                    &entry.card_id,
                    &entry.surface,
                    MatchKind::Pinyin,
                    1.0,
                );
            }
            return;
        }
        let mut candidate_idx = Vec::new();
        for syl in &syllables {
            if let Some(list) = self.index.pinyin_syl.get(syl) {
                for &i in list {
                    if !candidate_idx.contains(&i) {
                        candidate_idx.push(i);
                    }
                }
            }
        }
        if candidate_idx.len() > 64 {
            candidate_idx.truncate(64);
        }
        for i in candidate_idx {
            let entry = &self.index.pinyin_entries[i];
            if entry.syllables.len() != syllables.len() {
                continue;
            }
            let sim = syllable_similarity(&syllables, &entry.syllables);
            if sim + f32::EPSILON >= FUZZY_MIN {
                self.push_fuzzy(
                    hits,
                    win,
                    &entry.card_id,
                    &entry.surface,
                    MatchKind::Pinyin,
                    sim,
                );
            }
        }
    }

    fn fuzzy_meta(&self, win: &Window, hits: &mut Vec<MatchHit>) {
        let Some(code) = metaphone_key(&win.surface) else {
            return;
        };
        if let Some(entries) = self.index.meta_exact.get(&code) {
            for entry in entries {
                self.push_fuzzy(
                    hits,
                    win,
                    &entry.card_id,
                    &entry.surface,
                    MatchKind::Metaphone,
                    1.0,
                );
            }
        }
    }

    fn push_fuzzy(
        &self,
        hits: &mut Vec<MatchHit>,
        win: &Window,
        card_id: &str,
        surface: &str,
        kind: MatchKind,
        sim: f32,
    ) {
        if !self.eligible(card_id) {
            return;
        }
        hits.push(MatchHit {
            card_id: card_id.to_string(),
            surface: surface.to_string(),
            match_kind: kind,
            match_score: sim.clamp(0.0, 1.0),
            start: win.start,
            end: win.end,
            asr_conf: None,
        });
    }

    fn eligible(&self, card_id: &str) -> bool {
        self.cards.contains_key(card_id)
    }

    pub fn score(
        &self,
        hits: Vec<MatchHit>,
        ctx: &ContextSnapshot,
        asr_conf: &[TokenConf],
        weights: &ScoreWeights,
    ) -> Vec<ScoredHit> {
        let mut scored = Vec::with_capacity(hits.len());
        for mut hit in hits {
            let Some(card) = self.cards.get(&hit.card_id) else {
                continue;
            };
            if !card_visible(card, ctx) {
                continue;
            }
            let alpha = interval_alpha(&hit, asr_conf);
            hit.asr_conf = if asr_conf.is_empty() {
                hit.asr_conf
            } else {
                Some(alpha)
            };
            let c = ctx_score(card, ctx);
            let h = self
                .stats
                .get(&hit.card_id)
                .map(CardStats::effective_hits)
                .unwrap_or(0);
            let ell = length_penalty(hit.match_kind, &hit.surface);
            let m = hit.match_score.clamp(0.0, 1.0);
            let raw = weights.w_m * m
                + weights.w_c * c
                + weights.w_f * (1.0 + h as f32).ln()
                + weights.w_a * (1.0 - alpha)
                - weights.w_l * ell;
            let score = raw.clamp(0.0, 1.0);
            scored.push(ScoredHit::from_match(hit, score, c));
        }
        scored
    }

    /// Weighted interval scheduling. Same-card overlaps collapse to the best span first
    /// so a name and its own alias do not mark each other ambiguous.
    pub fn resolve_conflicts(&self, scored: Vec<ScoredHit>, amb_eps: f32) -> Vec<ScoredHit> {
        let mut scored = collapse_same_card(scored);
        if scored.is_empty() {
            return scored;
        }
        let n = scored.len();
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by(|&a, &b| {
            scored[a]
                .end
                .cmp(&scored[b].end)
                .then(scored[a].start.cmp(&scored[b].start))
        });
        let mut pred = vec![None; n];
        for i in 0..n {
            let start = scored[order[i]].start;
            for j in (0..i).rev() {
                if scored[order[j]].end <= start {
                    pred[i] = Some(j);
                    break;
                }
            }
        }
        let weight =
            |hit: &ScoredHit| hit.score + (hit.end.saturating_sub(hit.start) as f32) * 1e-4;
        let mut dp = vec![0f32; n + 1];
        for i in 1..=n {
            let idx = i - 1;
            let with = weight(&scored[order[idx]]) + pred[idx].map(|j| dp[j + 1]).unwrap_or(0.0);
            dp[i] = with.max(dp[i - 1]);
        }
        let mut chosen = vec![false; n];
        let mut i = n;
        while i > 0 {
            let idx = i - 1;
            let with = weight(&scored[order[idx]]) + pred[idx].map(|j| dp[j + 1]).unwrap_or(0.0);
            if with > dp[i - 1] + 1e-6 {
                chosen[idx] = true;
                i = pred[idx].map(|j| j + 1).unwrap_or(0);
            } else {
                i -= 1;
            }
        }
        for (i, &ord) in order.iter().enumerate() {
            scored[ord].kept = chosen[i];
        }
        for i in 0..scored.len() {
            if !scored[i].kept {
                continue;
            }
            for j in 0..scored.len() {
                if i == j || scored[j].kept || scored[i].card_id == scored[j].card_id {
                    continue;
                }
                let overlap = scored[i].start < scored[j].end && scored[j].start < scored[i].end;
                if overlap && (scored[i].score - scored[j].score).abs() < amb_eps {
                    scored[i].ambiguous = true;
                }
            }
        }
        scored
    }

    pub fn tier(&self, scored: &[ScoredHit], cfg: &TierConfig) -> Tiered {
        let mut hits = scored.to_vec();
        for hit in &mut hits {
            hit.tier = classify(hit, cfg);
        }
        let mut ops = Vec::new();
        let mut inject_ids: Vec<(f32, String)> = Vec::new();
        for hit in &hits {
            if !hit.kept {
                continue;
            }
            if hit.ambiguous {
                if hit.tier != Tier::Low {
                    inject_ids.push((hit.score, hit.card_id.clone()));
                }
                continue;
            }
            match hit.tier {
                Tier::High => {
                    if let Some(card) = self.cards.get(&hit.card_id) {
                        ops.push(RewriteOp {
                            start: hit.start,
                            end: hit.end,
                            replacement: card.name.clone(),
                            card_id: hit.card_id.clone(),
                            score: hit.score,
                        });
                    }
                }
                Tier::Mid => inject_ids.push((hit.score, hit.card_id.clone())),
                Tier::Low => {}
            }
        }
        ops.sort_by(|a, b| b.start.cmp(&a.start));
        inject_ids.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut seen = Vec::new();
        let mut inject_cards = Vec::new();
        for (_score, id) in inject_ids {
            if seen.contains(&id) {
                continue;
            }
            if let Some(card) = self.cards.get(&id) {
                if cfg.cloud_llm && card.privacy_scope == PrivacyScope::NeverCloud {
                    continue;
                }
                seen.push(id);
                inject_cards.push(card.clone());
                if inject_cards.len() >= cfg.inject_n {
                    break;
                }
            }
        }
        Tiered {
            hits,
            rewrite: RewritePlan { ops },
            inject_cards,
        }
    }
}

pub struct Tiered {
    pub hits: Vec<ScoredHit>,
    pub rewrite: RewritePlan,
    pub inject_cards: Vec<EntityCard>,
}

fn classify(hit: &ScoredHit, cfg: &TierConfig) -> Tier {
    if !hit.kept {
        return Tier::Low;
    }
    if hit.ambiguous {
        if hit.match_kind.is_exact() || hit.score >= cfg.mid {
            return Tier::Mid;
        }
        return Tier::Low;
    }
    if matches!(hit.match_kind, MatchKind::WordShape | MatchKind::Cantonese) {
        // Two ordinary words can have exactly the same spelling as a project name.
        return if hit.match_kind == MatchKind::WordShape && hit.ctx_score > 0.0 {
            Tier::High
        } else {
            Tier::Mid
        };
    }
    if matches!(
        hit.match_kind,
        MatchKind::SpelledInitials | MatchKind::MarkedWordShape
    ) {
        return Tier::High;
    }
    if matches!(
        hit.match_kind,
        MatchKind::Cantonese | MatchKind::Pinyin | MatchKind::Metaphone
    ) && hit.ctx_score == 0.0
        && hit.score >= cfg.high
    {
        return Tier::Mid;
    }
    if hit.score >= cfg.high || hit.match_kind.is_exact() {
        return Tier::High;
    }
    if hit.score >= cfg.mid {
        return Tier::Mid;
    }
    Tier::Low
}

fn collapse_same_card(mut hits: Vec<ScoredHit>) -> Vec<ScoredHit> {
    hits.sort_by(|a, b| {
        a.card_id
            .cmp(&b.card_id)
            // A stored misrecognition/alias outranks a same-span pinyin hit even when
            // the fused score is slightly lower (misrec m=0.95 vs pinyin m=1).
            .then(b.match_kind.is_exact().cmp(&a.match_kind.is_exact()))
            .then(b.score.total_cmp(&a.score))
            .then(b.end.saturating_sub(b.start).cmp(&a.end.saturating_sub(a.start)))
            .then(b.match_kind.rank().cmp(&a.match_kind.rank()))
    });
    let mut chosen: Vec<ScoredHit> = Vec::new();
    for hit in hits {
        let overlaps = chosen
            .iter()
            .any(|c| c.card_id == hit.card_id && c.start < hit.end && hit.start < c.end);
        if !overlaps {
            chosen.push(hit);
        }
    }
    chosen
}

fn card_visible(card: &EntityCard, ctx: &ContextSnapshot) -> bool {
    if !ctx.allow_retrieval {
        return false;
    }
    if card.privacy_scope == PrivacyScope::ProjectOnly {
        return ctx_score(card, ctx) > 0.0;
    }
    true
}

pub fn ctx_score(card: &EntityCard, ctx: &ContextSnapshot) -> f32 {
    if let Some(v) = ctx.project_match.get(&card.id) {
        return v.clamp(0.0, 1.0);
    }
    let mut best = 0.0f32;
    if let Some(pid) = &ctx.project_id {
        if card.project_tags.iter().any(|t| t == pid) {
            best = 1.0;
        }
        if let Some(v) = ctx.project_match.get(pid) {
            best = best.max(v.clamp(0.0, 1.0));
        }
    }
    for tag in &card.project_tags {
        if let Some(v) = ctx.project_match.get(tag) {
            best = best.max(v.clamp(0.0, 1.0));
        }
    }
    let hay = format!(
        "{} {} {}",
        ctx.app_name.as_deref().unwrap_or(""),
        ctx.window_title.as_deref().unwrap_or(""),
        ctx.cwd_or_repo.as_deref().unwrap_or("")
    );
    let hay = hay.to_lowercase();
    for tag in &card.project_tags {
        if tag.len() >= 2 && hay.contains(&tag.to_lowercase()) {
            best = best.max(0.8);
        }
    }
    best
}

fn length_penalty(kind: MatchKind, surface: &str) -> f32 {
    if kind.is_exact() {
        return 0.0;
    }
    match surface.chars().count() {
        0 | 1 => 0.5,
        2 => 0.3,
        3 => 0.15,
        _ => 0.0,
    }
}

fn interval_alpha(hit: &MatchHit, confs: &[TokenConf]) -> f32 {
    if confs.is_empty() {
        return hit.asr_conf.unwrap_or(1.0).clamp(0.0, 1.0);
    }
    let mut acc = 0.0;
    let mut n = 0;
    for tok in confs {
        if tok.start < hit.end && hit.start < tok.end {
            acc += tok.conf;
            n += 1;
        }
    }
    if n == 0 {
        1.0
    } else {
        (acc / n as f32).clamp(0.0, 1.0)
    }
}

fn syllable_similarity(a: &[String], b: &[String]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let dist = a.iter().zip(b.iter()).filter(|(x, y)| x != y).count();
    1.0 - dist as f32 / a.len() as f32
}

fn byte_char_index(s: &str) -> Vec<usize> {
    let mut map = vec![0; s.len() + 1];
    for (ci, (bi, _)) in s.char_indices().enumerate() {
        map[bi] = ci;
    }
    if !s.is_empty() {
        map[s.len()] = s.chars().count();
    }
    // Fill bytes inside a char with the char index so a bad offset still maps.
    let mut last = 0;
    for slot in &mut map {
        if *slot == 0 && last != 0 {
            *slot = last;
        } else {
            last = *slot;
        }
    }
    map
}

pub fn windows_for(norm: &NormalizedText) -> Vec<Window> {
    let chars: Vec<char> = norm.norm.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if is_han(chars[i]) {
            let mut j = i;
            while j < chars.len() && is_han(chars[j]) {
                j += 1;
            }
            let run = j - i;
            for start in 0..run {
                for len in 2..=8 {
                    if start + len > run {
                        break;
                    }
                    let cs = i + start;
                    let ce = cs + len;
                    if let Some((raw_s, raw_e)) = norm_span_to_raw(&norm.align, cs, ce) {
                        let surface: String = chars[cs..ce].iter().collect();
                        out.push(Window {
                            start: raw_s,
                            end: raw_e,
                            surface,
                        });
                    }
                }
            }
            i = j;
        } else if chars[i].is_ascii_alphanumeric() {
            let mut words = Vec::new();
            let mut k = i;
            while k < chars.len() {
                if chars[k].is_ascii_alphanumeric() || chars[k] == '\'' {
                    let ws = k;
                    while k < chars.len() && (chars[k].is_ascii_alphanumeric() || chars[k] == '\'')
                    {
                        k += 1;
                    }
                    words.push((ws, k));
                } else if chars[k] == ' ' {
                    k += 1;
                } else {
                    break;
                }
            }
            for a in 0..words.len() {
                for b in a..words.len().min(a + 3) {
                    let cs = words[a].0;
                    let ce = words[b].1;
                    if let Some((raw_s, raw_e)) = norm_span_to_raw(&norm.align, cs, ce) {
                        let surface: String = chars[cs..ce].iter().collect();
                        if surface.chars().any(|c| c.is_ascii_alphabetic())
                            && !(cs > 0 && identifier_char(chars[cs - 1]))
                            && !(ce < chars.len() && identifier_char(chars[ce]))
                        {
                            out.push(Window {
                                start: raw_s,
                                end: raw_e,
                                surface,
                            });
                        }
                    }
                }
            }
            i = k.max(i + 1);
        } else {
            i += 1;
        }
    }
    out
}

pub fn alias_pinyin(alias: &EntityAlias) -> Option<String> {
    alias.pinyin_key.clone().or_else(|| {
        let key = pinyin_key(&alias.surface);
        if key.is_empty() {
            None
        } else {
            Some(key)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::EntityAlias;
    use crate::text::apply_rewrite;

    fn sample_cards() -> Vec<EntityCard> {
        let mut tf = EntityCard::new("tf", "通富微电");
        tf.aliases = vec![
            EntityAlias::new("通富", "alias", "manual"),
            EntityAlias::new("TFME", "alias", "manual"),
            EntityAlias::new("通付微电", "misrecognition", "manual"),
        ];
        tf.project_tags = vec!["投研".into()];
        tf.description = "半导体封测公司".into();
        let mut pilot = EntityCard::new("pd", "PilotDeck");
        pilot.lang = Some("en".into());
        pilot.project_tags = vec!["PilotDeck".into()];
        vec![tf, pilot]
    }

    #[test]
    fn exact_misrec_and_english_name() {
        let matcher = Matcher::new(sample_cards());
        let text = "明天和通付微电开会，然后打开 PilotDeck";
        let norm = normalize_text(text);
        let hits = matcher.find_exact(&norm);
        assert!(hits.iter().any(|h| {
            h.card_id == "tf" && h.match_kind == MatchKind::ExactMisrec && h.surface == "通付微电"
        }));
        let mis = hits.iter().find(|h| h.surface == "通付微电").unwrap();
        assert_eq!(
            &text
                .chars()
                .skip(mis.start)
                .take(mis.end - mis.start)
                .collect::<String>(),
            "通付微电"
        );
        assert!(hits
            .iter()
            .any(|h| h.card_id == "pd" && h.match_kind == MatchKind::ExactName));
    }

    #[test]
    fn fuzzy_pinyin_near_miss() {
        let matcher = Matcher::new(sample_cards());
        let text = "联系通付伟电";
        let norm = normalize_text(text);
        let wins = windows_for(&norm);
        let hits = matcher.find_fuzzy(&wins);
        assert!(
            hits.iter()
                .any(|h| h.card_id == "tf" && h.match_kind == MatchKind::Pinyin),
            "expected pinyin hit, got {hits:?}"
        );
    }

    #[test]
    fn fuzzy_metaphone_typo() {
        let matcher = Matcher::new(sample_cards());
        let norm = normalize_text("open PiletDeck now");
        let hits = matcher.find_fuzzy(&windows_for(&norm));
        assert!(hits
            .iter()
            .any(|h| h.card_id == "pd" && h.match_kind == MatchKind::Metaphone));
    }

    #[test]
    fn interval_scheduling_picks_non_overlapping_max() {
        let matcher = Matcher::new(vec![]);
        let mk = |start, end, score| ScoredHit {
            card_id: format!("{start}-{end}"),
            surface: String::new(),
            match_kind: MatchKind::Pinyin,
            match_score: score,
            start,
            end,
            asr_conf: None,
            score,
            ctx_score: 0.0,
            kept: false,
            ambiguous: false,
            tier: Tier::Low,
        };
        let resolved =
            matcher.resolve_conflicts(vec![mk(0, 2, 0.5), mk(1, 3, 0.9), mk(3, 5, 0.4)], AMB_EPS);
        let kept: Vec<_> = resolved
            .iter()
            .filter(|h| h.kept)
            .map(|h| h.start)
            .collect();
        assert!(kept.contains(&1) && kept.contains(&3));
        assert!(!kept.contains(&0));
    }

    #[test]
    fn ambiguity_gap_blocks_rewrite_across_cards() {
        let mut a = EntityCard::new("a", "甲公司");
        let mut b = EntityCard::new("b", "乙公司");
        a.aliases.push(EntityAlias::new("甲乙", "alias", "manual"));
        b.aliases.push(EntityAlias::new("甲乙", "alias", "manual"));
        let matcher = Matcher::new(vec![a, b]);
        let hits = vec![
            ScoredHit {
                card_id: "a".into(),
                surface: "甲乙".into(),
                match_kind: MatchKind::ExactAlias,
                match_score: 1.0,
                start: 0,
                end: 2,
                asr_conf: None,
                score: 0.92,
                ctx_score: 0.0,
                kept: false,
                ambiguous: false,
                tier: Tier::Low,
            },
            ScoredHit {
                card_id: "b".into(),
                surface: "甲乙".into(),
                match_kind: MatchKind::ExactAlias,
                match_score: 1.0,
                start: 0,
                end: 2,
                asr_conf: None,
                score: 0.88,
                ctx_score: 0.0,
                kept: false,
                ambiguous: false,
                tier: Tier::Low,
            },
        ];
        let resolved = matcher.resolve_conflicts(hits, 0.1);
        assert!(resolved.iter().any(|h| h.kept && h.ambiguous));
        let tiered = matcher.tier(&resolved, &TierConfig::default());
        assert!(tiered.rewrite.ops.is_empty());
        assert!(!tiered.inject_cards.is_empty());
    }

    #[test]
    fn same_card_prefix_is_not_ambiguous() {
        let matcher = Matcher::new(sample_cards());
        let text = "通富微电发布财报";
        let pipeline_hits = {
            let norm = normalize_text(text);
            let mut hits = matcher.find_exact(&norm);
            hits.extend(matcher.find_fuzzy(&windows_for(&norm)));
            hits
        };
        let scored = matcher.score(
            pipeline_hits,
            &ContextSnapshot::default(),
            &[],
            &ScoreWeights::default(),
        );
        let resolved = matcher.resolve_conflicts(scored, AMB_EPS);
        let kept_tf: Vec<_> = resolved
            .iter()
            .filter(|h| h.kept && h.card_id == "tf")
            .collect();
        assert_eq!(kept_tf.len(), 1);
        assert!(!kept_tf[0].ambiguous);
        let tiered = matcher.tier(&resolved, &TierConfig::default());
        let rewritten = apply_rewrite(text, &tiered.rewrite);
        assert!(rewritten.contains("通富微电"));
    }

    #[test]
    fn tiers_follow_exact_and_score_bands() {
        let matcher = Matcher::new(sample_cards());
        let ctx = ContextSnapshot {
            project_id: Some("投研".into()),
            ..ContextSnapshot::default()
        };
        let norm = normalize_text("通付微电");
        let exact = matcher.find_exact(&norm);
        let scored = matcher.score(exact, &ctx, &[], &ScoreWeights::default());
        assert!(scored[0].score < 0.9);
        let resolved = matcher.resolve_conflicts(scored, AMB_EPS);
        let tiered = matcher.tier(&resolved, &TierConfig::default());
        assert_eq!(tiered.hits[0].tier, Tier::High);
        assert_eq!(tiered.rewrite.ops.len(), 1);
        assert_eq!(tiered.rewrite.ops[0].replacement, "通富微电");

        let fuzzy = matcher.find_fuzzy(&windows_for(&normalize_text("通付伟电")));
        let scored = matcher.score(fuzzy, &ctx, &[], &ScoreWeights::default());
        let best = scored
            .iter()
            .filter(|h| h.card_id == "tf")
            .max_by(|a, b| a.score.total_cmp(&b.score))
            .expect("pinyin");
        assert!(
            (best.score - 0.75).abs() < 0.02,
            "score {} surface {} len {}",
            best.score,
            best.surface,
            best.end - best.start
        );
        let resolved = matcher.resolve_conflicts(scored, AMB_EPS);
        let tiered = matcher.tier(&resolved, &TierConfig::default());
        assert!(tiered.rewrite.ops.is_empty());
        assert!(tiered.inject_cards.iter().any(|c| c.id == "tf"));

        let low_ctx = ContextSnapshot::default();
        let fuzzy = matcher.find_fuzzy(&windows_for(&normalize_text("通付伟电")));
        let scored = matcher.score(fuzzy, &low_ctx, &[], &ScoreWeights::default());
        let resolved = matcher.resolve_conflicts(scored, AMB_EPS);
        let tiered = matcher.tier(&resolved, &TierConfig::default());
        assert!(tiered.inject_cards.is_empty());
        assert!(tiered.rewrite.ops.is_empty());
        assert!(tiered.hits.iter().all(|h| h.tier == Tier::Low || !h.kept));
    }

    #[test]
    fn rewrite_mixed_chinese_english_offsets() {
        let matcher = Matcher::new(sample_cards());
        let text = "用PilotDeck看通付微电";
        let norm = normalize_text(text);
        let mut hits = matcher.find_exact(&norm);
        hits.extend(matcher.find_fuzzy(&windows_for(&norm)));
        let scored = matcher.score(
            hits,
            &ContextSnapshot::default(),
            &[],
            &ScoreWeights::default(),
        );
        let resolved = matcher.resolve_conflicts(scored, AMB_EPS);
        let tiered = matcher.tier(&resolved, &TierConfig::default());
        let out = apply_rewrite(text, &tiered.rewrite);
        assert_eq!(out, "用PilotDeck看通富微电");
        let mis = tiered
            .rewrite
            .ops
            .iter()
            .find(|op| op.card_id == "tf")
            .unwrap();
        let slice: String = text
            .chars()
            .skip(mis.start)
            .take(mis.end - mis.start)
            .collect();
        assert_eq!(slice, "通付微电");
    }
}
