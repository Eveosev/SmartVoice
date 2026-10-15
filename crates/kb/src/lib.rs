//! Personal knowledge base: entity cards, matching, two-phase retrieval.
//!
//! See `docs/design/KB_DESIGN.md`. Phase 1 prefetches during streaming ASR
//! (no text mutation). Phase 2 validates after the user releases the hotkey.

pub mod card;
pub mod learn;
pub mod matcher;
pub mod retrieval;
pub mod score;

pub use card::{EntityAlias, EntityCard, PrivacyScope};
pub use learn::{AutoLearn, Correction};
pub use matcher::{MatchHit, Matcher};
pub use retrieval::{RetrievalPipeline, RetrievalResult, SessionPool};
pub use score::{
    apply_confidence_corrections, char_similarity, effective_fuzzy_threshold, fused_score,
    span_confidence, AsrSpan, CorrectionConfig, CorrectionOutcome, RewriteOp, ScoreWeights,
    SurfaceEntry,
};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum KbError {
    #[error("card not found: {0}")]
    NotFound(String),
    #[error("invalid card: {0}")]
    Invalid(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_phase_empty_transcript() {
        let matcher = Matcher::new(vec![]);
        let mut pipeline = RetrievalPipeline::new(matcher);
        pipeline.on_stable_fragment("");
        let result = pipeline.finalize("");
        assert!(result.cards.is_empty());
        assert!(result.hotwords.is_empty());
    }
}
