//! Confidence-weighted entity correction.
//!
//! Score (KB_DESIGN §9), clamped to `[0, 1]`:
//! `w_m·m + w_c·c + w_f·ln(1+h) + w_a·(1-α) - w_l·ℓ`
//!
//! When weighting is off, `α` is treated as 1 so the ASR term is zero and no
//! span is rewritten. Low-confidence spans (mean token probability below
//! `low_conf_below`) use `fuzzy_threshold - low_conf_delta`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy)]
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

#[derive(Debug, Clone, Copy)]
pub struct CorrectionConfig {
    pub enabled: bool,
    pub fuzzy_threshold: f32,
    pub low_conf_below: f32,
    pub low_conf_delta: f32,
    /// Fuzzy hits below this fused score are dropped. Exact hits are kept.
    pub min_fuzzy_score: f32,
    pub weights: ScoreWeights,
}

impl Default for CorrectionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            fuzzy_threshold: 0.75,
            low_conf_below: 0.6,
            low_conf_delta: 0.10,
            min_fuzzy_score: 0.75,
            weights: ScoreWeights::default(),
        }
    }
}

/// Character span + whisper probability. Offsets match the transcript.
#[derive(Debug, Clone, Copy)]
pub struct AsrSpan {
    pub start: usize,
    pub end: usize,
    pub prob: f32,
}

#[derive(Debug, Clone)]
pub struct SurfaceEntry {
    pub card_id: String,
    pub canonical: String,
    pub surface: String,
    pub description: String,
    pub recent_hits: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RewriteOp {
    pub start: usize,
    pub end: usize,
    pub replacement: String,
    pub card_id: String,
    pub score: f32,
    pub asr_conf: Option<f32>,
    pub exact: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CorrectionOutcome {
    pub text: String,
    pub plan: Vec<RewriteOp>,
}

pub fn span_confidence(spans: &[AsrSpan], start: usize, end: usize) -> Option<f32> {
    if end <= start {
        return None;
    }
    let mut sum = 0.0f32;
    let mut n = 0u32;
    for span in spans {
        if span.end <= start || span.start >= end {
            continue;
        }
        sum += span.prob;
        n += 1;
    }
    if n == 0 {
        None
    } else {
        Some((sum / n as f32).clamp(0.0, 1.0))
    }
}

pub fn effective_fuzzy_threshold(asr_conf: Option<f32>, cfg: &CorrectionConfig) -> f32 {
    if !cfg.enabled {
        return cfg.fuzzy_threshold;
    }
    match asr_conf {
        Some(conf) if conf < cfg.low_conf_below => {
            (cfg.fuzzy_threshold - cfg.low_conf_delta).max(0.0)
        }
        _ => cfg.fuzzy_threshold,
    }
}

pub fn fused_score(
    match_score: f32,
    ctx_score: f32,
    recent_hits: u32,
    asr_conf: Option<f32>,
    window_chars: usize,
    fuzzy: bool,
    cfg: &CorrectionConfig,
) -> f32 {
    let alpha = if cfg.enabled {
        asr_conf.unwrap_or(1.0).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let ell = if fuzzy {
        match window_chars {
            0..=2 => 0.3,
            3 => 0.15,
            _ => 0.0,
        }
    } else {
        0.0
    };
    let w = &cfg.weights;
    let score = w.w_m * match_score
        + w.w_c * ctx_score
        + w.w_f * (1.0 + recent_hits as f32).ln()
        + w.w_a * (1.0 - alpha)
        - w.w_l * ell;
    score.clamp(0.0, 1.0)
}

pub fn char_similarity(a: &str, b: &str) -> f32 {
    let ac: Vec<char> = a.chars().flat_map(|c| c.to_lowercase()).collect();
    let bc: Vec<char> = b.chars().flat_map(|c| c.to_lowercase()).collect();
    if ac.is_empty() || ac.len() != bc.len() || ac.len() > 32 {
        return 0.0;
    }
    let dist = levenshtein(&ac, &bc);
    1.0 - (dist as f32) / (ac.len() as f32)
}

fn levenshtein(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

pub fn apply_confidence_corrections(
    text: &str,
    spans: &[AsrSpan],
    entries: &[SurfaceEntry],
    cfg: &CorrectionConfig,
) -> CorrectionOutcome {
    if !cfg.enabled || text.is_empty() || entries.is_empty() {
        return CorrectionOutcome {
            text: text.to_string(),
            plan: Vec::new(),
        };
    }
    let chars: Vec<char> = text.chars().collect();
    let mut candidates = Vec::new();
    for entry in entries {
        if entry.surface.is_empty() || entry.surface == entry.canonical {
            continue;
        }
        let n = entry.surface.chars().count();
        if !(2..=32).contains(&n) || chars.len() < n {
            continue;
        }
        let mut i = 0;
        while i + n <= chars.len() {
            let window: String = chars[i..i + n].iter().collect();
            let sim = char_similarity(&window, &entry.surface);
            let exact = sim >= 0.999;
            let conf = span_confidence(spans, i, i + n);
            let threshold = effective_fuzzy_threshold(conf, cfg);
            let fuzzy_ok = !exact && sim + 1e-4 >= threshold;
            if exact || fuzzy_ok {
                let score = fused_score(sim, 0.0, entry.recent_hits, conf, n, !exact, cfg);
                if exact || score >= cfg.min_fuzzy_score {
                    candidates.push(RewriteOp {
                        start: i,
                        end: i + n,
                        replacement: entry.canonical.clone(),
                        card_id: entry.card_id.clone(),
                        score,
                        asr_conf: conf,
                        exact,
                    });
                    i += n;
                    continue;
                }
            }
            i += 1;
        }
    }
    let plan = resolve_overlaps(candidates);
    CorrectionOutcome {
        text: apply_ops(text, &plan),
        plan,
    }
}

fn overlaps(a: &RewriteOp, b: &RewriteOp) -> bool {
    a.start < b.end && b.start < a.end
}

fn resolve_overlaps(mut candidates: Vec<RewriteOp>) -> Vec<RewriteOp> {
    candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(b.exact.cmp(&a.exact))
    });
    let mut kept: Vec<RewriteOp> = Vec::new();
    let mut ambiguous: Vec<usize> = Vec::new();
    for cand in candidates {
        if let Some((idx, other)) = kept.iter().enumerate().find(|(_, k)| overlaps(k, &cand)) {
            if (other.score - cand.score).abs() < 0.1 {
                ambiguous.push(idx);
            }
            continue;
        }
        kept.push(cand);
    }
    ambiguous.sort_unstable();
    ambiguous.dedup();
    for idx in ambiguous.into_iter().rev() {
        kept.remove(idx);
    }
    kept.sort_by_key(|op| op.start);
    kept
}

fn apply_ops(text: &str, ops: &[RewriteOp]) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    let mut ordered = ops.to_vec();
    ordered.sort_by(|a, b| b.start.cmp(&a.start));
    for op in ordered {
        if op.start > chars.len() || op.end > chars.len() || op.start >= op.end {
            continue;
        }
        let replacement: Vec<char> = op.replacement.chars().collect();
        chars.splice(op.start..op.end, replacement);
    }
    chars.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry() -> SurfaceEntry {
        SurfaceEntry {
            card_id: "c1".into(),
            canonical: "通富微电".into(),
            surface: "通付微电".into(),
            description: "半导体封测公司".into(),
            recent_hits: 0,
        }
    }

    fn spans_for(text: &str, prob: f32) -> Vec<AsrSpan> {
        let n = text.chars().count();
        vec![AsrSpan {
            start: 0,
            end: n,
            prob,
        }]
    }

    fn cfg(enabled: bool) -> CorrectionConfig {
        CorrectionConfig {
            enabled,
            fuzzy_threshold: 0.80,
            low_conf_below: 0.6,
            low_conf_delta: 0.10,
            min_fuzzy_score: 0.40,
            ..CorrectionConfig::default()
        }
    }

    #[test]
    fn weighting_off_does_not_rewrite() {
        let text = "去通付微电开会";
        let out =
            apply_confidence_corrections(text, &spans_for(text, 0.2), &[entry()], &cfg(false));
        assert_eq!(out.text, text);
        assert!(out.plan.is_empty());
    }

    #[test]
    fn low_confidence_lowers_fuzzy_threshold_and_rewrites() {
        // One edit away from the known misrecognition, not an exact surface hit.
        let text = "去通附微电开会";
        assert!((char_similarity("通附微电", "通付微电") - 0.75).abs() < 1e-6);
        let low = cfg(true);
        assert!((effective_fuzzy_threshold(Some(0.4), &low) - 0.70).abs() < 1e-6);
        assert!((effective_fuzzy_threshold(Some(0.95), &low) - 0.80).abs() < 1e-6);
        let out = apply_confidence_corrections(text, &spans_for(text, 0.4), &[entry()], &low);
        assert_eq!(out.text, "去通富微电开会");
        assert_eq!(out.plan.len(), 1);
        assert!((out.plan[0].asr_conf.unwrap() - 0.4).abs() < 1e-4);

        let high = apply_confidence_corrections(text, &spans_for(text, 0.95), &[entry()], &low);
        assert_eq!(high.text, text, "high confidence keeps the base threshold");
    }

    #[test]
    fn asr_term_increases_score_only_when_enabled() {
        let on = cfg(true);
        let mut off = on;
        off.enabled = false;
        let low = fused_score(0.75, 0.0, 0, Some(0.4), 4, true, &on);
        let missing = fused_score(0.75, 0.0, 0, Some(1.0), 4, true, &on);
        let disabled = fused_score(0.75, 0.0, 0, Some(0.4), 4, true, &off);
        assert!(low > missing);
        assert!((disabled - missing).abs() < 1e-5);
        // w_a * (1 - 0.4) = 0.06
        assert!((low - missing - 0.06).abs() < 1e-4);
    }

    #[test]
    fn synthetic_token_spans_feed_the_score() {
        let text = "通附微电";
        let spans = vec![
            AsrSpan {
                start: 0,
                end: 2,
                prob: 0.3,
            },
            AsrSpan {
                start: 2,
                end: 4,
                prob: 0.5,
            },
        ];
        let conf = span_confidence(&spans, 0, 4).unwrap();
        assert!((conf - 0.4).abs() < 1e-6);
        let out = apply_confidence_corrections(text, &spans, &[entry()], &cfg(true));
        assert_eq!(out.text, "通富微电");
        assert!(
            (out.plan[0].score - fused_score(0.75, 0.0, 0, Some(0.4), 4, true, &cfg(true))).abs()
                < 1e-4
        );
    }
}
