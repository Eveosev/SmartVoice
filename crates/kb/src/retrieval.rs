//! Two-phase streaming entity retrieval.
//!
//! Phase 1: on stable ASR fragments, recall cards into a session pool and
//! publish hotwords. Do **not** rewrite the transcript.
//! Phase 2: after release, re-match the full text, drop stale hits, cap Top-N.

use crate::card::EntityCard;
use crate::matcher::{MatchHit, Matcher};

const DEFAULT_TOP_N: usize = 5;
const DEFAULT_HOTWORD_CAP: usize = 100;

#[derive(Debug, Clone)]
pub struct SessionPool {
    hits: Vec<MatchHit>,
}

impl SessionPool {
    pub fn new() -> Self {
        Self { hits: Vec::new() }
    }

    pub fn insert(&mut self, hit: MatchHit) {
        if !self.hits.iter().any(|h| h.card_id == hit.card_id) {
            self.hits.push(hit);
        }
    }

    pub fn retain_present(&mut self, text: &str) {
        self.hits.retain(|h| text.contains(&h.surface));
    }

    pub fn hits(&self) -> &[MatchHit] {
        &self.hits
    }
}

impl Default for SessionPool {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone)]
pub struct RetrievalResult {
    pub cards: Vec<EntityCard>,
    pub hotwords: Vec<String>,
    pub prompt_block: String,
}

#[derive(Debug)]
pub struct RetrievalPipeline {
    matcher: Matcher,
    pool: SessionPool,
    top_n: usize,
}

impl RetrievalPipeline {
    pub fn new(matcher: Matcher) -> Self {
        Self {
            matcher,
            pool: SessionPool::new(),
            top_n: DEFAULT_TOP_N,
        }
    }

    /// Phase 1: prefetch only.
    pub fn on_stable_fragment(&mut self, fragment: &str) -> Vec<String> {
        for hit in self.matcher.find(fragment) {
            self.pool.insert(hit);
        }
        self.hotwords()
    }

    /// Phase 2: validate + finalize.
    pub fn finalize(&mut self, full_transcript: &str) -> RetrievalResult {
        self.pool.retain_present(full_transcript);
        for hit in self.matcher.find(full_transcript) {
            self.pool.insert(hit);
        }
        let cards: Vec<EntityCard> = self
            .matcher
            .cards()
            .iter()
            .filter(|c| self.pool.hits.iter().any(|h| h.card_id == c.id))
            .take(self.top_n)
            .cloned()
            .collect();
        let prompt_block = cards
            .iter()
            .map(EntityCard::prompt_line)
            .collect::<Vec<_>>()
            .join("\n");
        RetrievalResult {
            hotwords: self.hotwords(),
            cards,
            prompt_block,
        }
    }

    fn hotwords(&self) -> Vec<String> {
        let mut words: Vec<String> = self.pool.hits.iter().map(|h| h.surface.clone()).collect();
        words.sort();
        words.dedup();
        words.truncate(DEFAULT_HOTWORD_CAP);
        words
    }
}
