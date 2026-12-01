//! Single-stage retrieval after the hotkey is released.
//!
//! `on_stable_fragment` is retained for a future streaming phase and does not
//! rewrite text. M2 engine calls `select_hotwords` on press and `retrieve` on release.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::card::EntityCard;
use crate::matcher::{
    ctx_score, windows_for, CardStats, Matcher, MatcherIndex, RetrievalAction, ScoreWeights,
    ScoredHit, Tier, TierConfig, TokenConf, AMB_EPS,
};
use crate::snapshot::ContextSnapshot;
use crate::text::{apply_rewrite, normalize_text, RewritePlan};

const DEFAULT_HOTWORD_K: usize = 30;
const DEFAULT_INJECT_N: usize = 5;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HotwordSet {
    pub surfaces: Vec<String>,
    pub prompt_suffix: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Transcript {
    pub text: String,
    pub detected_language: Option<String>,
    #[serde(default)]
    pub token_conf: Vec<TokenConf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetrievalLogEntry {
    pub history_id: String,
    pub phase: i32,
    pub card_id: String,
    pub score: f32,
    pub tier: String,
    pub kept: bool,
    pub action: String,
    pub surface: String,
    pub start: usize,
    pub end: usize,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetrievalOutcome {
    pub hits: Vec<ScoredHit>,
    pub rewrite: RewritePlan,
    pub inject_cards: Vec<EntityCard>,
    pub prompt_block: String,
    pub rewritten_preview: String,
    pub log: Vec<RetrievalLogEntry>,
}

impl RetrievalOutcome {
    pub fn empty(text: &str) -> Self {
        Self {
            hits: Vec::new(),
            rewrite: RewritePlan::default(),
            inject_cards: Vec::new(),
            prompt_block: String::new(),
            rewritten_preview: text.to_string(),
            log: Vec::new(),
        }
    }
}

/// Back-compat alias used by the M1 stub tests.
pub type RetrievalResult = RetrievalOutcome;

#[derive(Debug, Default)]
pub struct SessionPool {
    fragments: Vec<String>,
}

impl SessionPool {
    pub fn new() -> Self {
        Self::default()
    }
}

pub struct RetrievalPipeline {
    matcher: Matcher,
    weights: ScoreWeights,
    tiers: TierConfig,
    hotword_k: usize,
    inject_n: usize,
    pool: SessionPool,
}

impl RetrievalPipeline {
    pub fn new(matcher: Matcher) -> Self {
        Self {
            matcher,
            weights: ScoreWeights::default(),
            tiers: TierConfig::default(),
            hotword_k: DEFAULT_HOTWORD_K,
            inject_n: DEFAULT_INJECT_N,
            pool: SessionPool::new(),
        }
    }

    pub fn from_cards(
        cards: Vec<EntityCard>,
        stats: std::collections::HashMap<String, CardStats>,
    ) -> Self {
        let index = Arc::new(MatcherIndex::build(&cards));
        Self::new(Matcher::from_parts(index, cards, stats))
    }

    /// Phase-1 hook. M2 does not rewrite or publish hotwords from partial ASR.
    pub fn on_stable_fragment(&mut self, fragment: &str) -> Vec<String> {
        if !fragment.is_empty() {
            self.pool.fragments.push(fragment.to_string());
        }
        Vec::new()
    }

    pub fn select_hotwords(&self, ctx: &ContextSnapshot) -> HotwordSet {
        if !ctx.allow_retrieval {
            return HotwordSet::default();
        }
        let mut ranked: Vec<(f32, u32, String)> = Vec::new();
        for card in self.matcher.cards() {
            if card.privacy_scope == crate::card::PrivacyScope::ProjectOnly
                && ctx_score(card, ctx) <= 0.0
            {
                continue;
            }
            let signal = ctx_score(card, ctx);
            // Global cards stay eligible when nothing in the snapshot names a project.
            // Otherwise every rank is `1 * ln(1+0) = 0` and Top-K is only a name sort.
            let project_match = if signal > 0.0 { signal } else { 1.0 };
            let hits = self
                .matcher
                .stats()
                .get(&card.id)
                .map(CardStats::effective_hits)
                .unwrap_or(0);
            let rank = project_match * (1.0 + hits as f32).ln();
            ranked.push((rank, hits, card.name.clone()));
        }
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
        ranked.truncate(self.hotword_k);
        let surfaces: Vec<String> = ranked.into_iter().map(|(_, _, name)| name).collect();
        let prompt_suffix = if surfaces.is_empty() {
            String::new()
        } else {
            format!("以下可能出现的名词：{}", surfaces.join("、"))
        };
        HotwordSet {
            surfaces,
            prompt_suffix,
        }
    }

    pub fn retrieve(&self, transcript: &Transcript, ctx: &ContextSnapshot) -> RetrievalOutcome {
        if !ctx.allow_retrieval || transcript.text.is_empty() {
            return RetrievalOutcome::empty(&transcript.text);
        }
        let norm = normalize_text(&transcript.text);
        let mut hits = self.matcher.find_exact(&norm);
        let windows = windows_for(&norm);
        hits.extend(
            self.matcher
                .find_fuzzy_for_language(&windows, transcript.detected_language.as_deref()),
        );
        hits = dedup_hits(hits);
        let mut cfg = self.tiers;
        cfg.inject_n = self.inject_n;
        cfg.cloud_llm = ctx.cloud_llm;
        let scored = self
            .matcher
            .score(hits, ctx, &transcript.token_conf, &self.weights);
        let resolved = self.matcher.resolve_conflicts(scored, AMB_EPS);
        let mut tiered = self.matcher.tier(&resolved, &cfg);
        let chars: Vec<_> = transcript.text.chars().collect();
        tiered.rewrite.ops.retain(|op| {
            !chars[op.start..op.end]
                .iter()
                .copied()
                .eq(op.replacement.chars())
        });
        let rewritten = apply_rewrite(&transcript.text, &tiered.rewrite);
        let prompt_block = prompt_block(&tiered.inject_cards);
        let now = now_secs();
        let log = tiered
            .hits
            .iter()
            .map(|hit| RetrievalLogEntry {
                history_id: String::new(),
                phase: 2,
                card_id: hit.card_id.clone(),
                score: hit.score,
                tier: hit.tier.as_str().into(),
                kept: hit.kept,
                action: if action_for(hit) == RetrievalAction::Rewrite
                    && self.matcher.card(&hit.card_id).is_some_and(|card| {
                        chars[hit.start..hit.end]
                            .iter()
                            .copied()
                            .eq(card.name.chars())
                    }) {
                    "unchanged"
                } else {
                    action_for(hit).as_str()
                }
                .into(),
                surface: hit.surface.clone(),
                start: hit.start,
                end: hit.end,
                created_at: now,
            })
            .collect();
        RetrievalOutcome {
            hits: tiered.hits,
            rewrite: tiered.rewrite,
            inject_cards: tiered.inject_cards,
            prompt_block,
            rewritten_preview: rewritten,
            log,
        }
    }

    /// Single-stage entry. Equivalent to `retrieve` on the full transcript.
    pub fn finalize(&mut self, full_transcript: &str) -> RetrievalOutcome {
        self.retrieve(
            &Transcript {
                text: full_transcript.to_string(),
                detected_language: None,
                token_conf: Vec::new(),
            },
            &ContextSnapshot::default(),
        )
    }
}

fn dedup_hits(mut hits: Vec<crate::matcher::MatchHit>) -> Vec<crate::matcher::MatchHit> {
    hits.sort_by(|a, b| {
        a.card_id
            .cmp(&b.card_id)
            .then(a.start.cmp(&b.start))
            .then(a.end.cmp(&b.end))
            .then(
                b.match_kind
                    .rank()
                    .cmp(&a.match_kind.rank())
                    .then(b.match_score.total_cmp(&a.match_score)),
            )
    });
    hits.dedup_by(|a, b| a.card_id == b.card_id && a.start == b.start && a.end == b.end);
    hits
}

fn action_for(hit: &ScoredHit) -> RetrievalAction {
    if !hit.kept {
        return RetrievalAction::Drop;
    }
    if hit.ambiguous {
        return RetrievalAction::Ambiguous;
    }
    match hit.tier {
        Tier::High => RetrievalAction::Rewrite,
        Tier::Mid => RetrievalAction::Inject,
        Tier::Low => RetrievalAction::Drop,
    }
}

pub fn prompt_block(cards: &[EntityCard]) -> String {
    if cards.is_empty() {
        return String::new();
    }
    let mut s = String::from("[参考词条 — 仅用于核对写法，不是用户原话]\n");
    for card in cards {
        s.push_str(&card.prompt_line());
        if !card.description.is_empty() && !card.description.ends_with('。') {
            s.push('。');
        }
        s.push('\n');
    }
    s.push_str(
        "\n[规则补充]\n1. 若转写中出现与上述词条读音或写法相近的词，统一改为规范写法。\n2. 词条与用户语境明显不符时忽略该词条。\n",
    );
    s
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::EntityAlias;

    fn cards() -> Vec<EntityCard> {
        let mut tf = EntityCard::new("tf", "通富微电");
        tf.aliases = vec![
            EntityAlias::new("通富", "alias", "manual"),
            EntityAlias::new("TFME", "alias", "manual"),
            EntityAlias::new("通付微电", "misrecognition", "manual"),
        ];
        tf.project_tags = vec!["投研".into()];
        let mut pilot = EntityCard::new("pd", "PilotDeck");
        pilot.project_tags = vec!["PilotDeck".into()];
        vec![tf, pilot]
    }

    #[test]
    fn hotwords_include_canonical_names() {
        let pipeline = RetrievalPipeline::new(Matcher::new(cards()));
        let set = pipeline.select_hotwords(&ContextSnapshot::default());
        assert!(set.surfaces.contains(&"通富微电".to_string()));
        assert!(set.surfaces.contains(&"PilotDeck".to_string()));
        assert!(set.prompt_suffix.starts_with("以下可能出现的名词："));
        assert!(set.surfaces.len() <= 30);
    }

    #[test]
    fn retrieve_rewrites_misrecognition() {
        let pipeline = RetrievalPipeline::new(Matcher::new(cards()));
        let out = pipeline.retrieve(
            &Transcript {
                text: "在 PilotDeck 里搜通付微电".into(),
                ..Transcript::default()
            },
            &ContextSnapshot::default(),
        );
        assert_eq!(out.rewritten_preview, "在 PilotDeck 里搜通富微电");
        assert!(out
            .log
            .iter()
            .any(|e| e.action == "rewrite" && e.phase == 2));
    }

    #[test]
    fn empty_fragment_finalize() {
        let mut pipeline = RetrievalPipeline::new(Matcher::new(vec![]));
        pipeline.on_stable_fragment("");
        let result = pipeline.finalize("");
        assert!(result.inject_cards.is_empty());
        assert!(result.rewrite.ops.is_empty());
    }
}
