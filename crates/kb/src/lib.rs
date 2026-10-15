//! Personal knowledge base: entity cards, pinyin keys, matcher, single-stage retrieval.
//!
//! See `docs/KB_DESIGN.md` and `docs/KB_ALGORITHM.md`.
//! Streaming phase 1 (`on_stable_fragment`) is kept but the engine does not call it.

pub mod card;
pub mod learn;
pub mod matcher;
pub mod pinyin;
pub mod retrieval;
pub mod snapshot;
pub mod store;
pub mod text;

pub use card::{CardQuery, EntityAlias, EntityCard, ImportReport, PrivacyScope};
pub use learn::{diff_pairs, AutoLearn, Correction, CorrectionEvent, LEARN_THRESHOLD};
pub use matcher::{
    CardStats, MatchHit, MatchKind, Matcher, MatcherIndex, RetrievalAction, ScoreWeights,
    ScoredHit, Tier, TierConfig, TokenConf, Window, AMB_EPS,
};
pub use pinyin::{metaphone_key, normalize_confused, pinyin_key};
pub use retrieval::{
    prompt_block, HotwordSet, RetrievalLogEntry, RetrievalOutcome, RetrievalPipeline,
    RetrievalResult, SessionPool, Transcript,
};
pub use snapshot::ContextSnapshot;
pub use store::KbStore;
pub use text::{apply_rewrite, normalize_text, AlignMap, NormalizedText, RewriteOp, RewritePlan};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum KbError {
    #[error("card not found: {0}")]
    NotFound(String),
    #[error("invalid card: {0}")]
    Invalid(String),
    #[error("storage: {0}")]
    Storage(String),
    #[error("csv: {0}")]
    Csv(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_phase_empty_transcript_does_not_rewrite() {
        let matcher = Matcher::new(vec![]);
        let mut pipeline = RetrievalPipeline::new(matcher);
        let hotwords = pipeline.on_stable_fragment("");
        assert!(hotwords.is_empty());
        let result = pipeline.finalize("");
        assert!(result.inject_cards.is_empty());
        assert!(result.rewrite.ops.is_empty());
    }
}
