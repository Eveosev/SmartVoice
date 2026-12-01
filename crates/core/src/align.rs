//! Stable three-layer aligner for streaming hypotheses.
//!
//! `partial` is the latest unstable tail. `tentative` has been agreed by two
//! consecutive hypotheses and can still be revised inside the lookback window.
//! `locked` (the soft final layer) sits past that window, before the last long
//! pause, or behind sentence-ending punctuation. The overlay is not wired here;
//! callers in later milestones turn [`TextLayers`] into `dictation-partial`.

use serde::{Deserialize, Serialize};
use std::ops::Range;

/// One alignment unit. Chinese is one character; ASCII words stay whole.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unit {
    pub text: String,
    /// Audio time of this unit, when the decoder supplied one.
    pub t_ms: Option<u64>,
}

/// A replacement inside `locked + tentative`, in character offsets of the
/// text from before this update. `end` is exclusive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revision {
    pub start: usize,
    pub end: usize,
    pub old: String,
    pub new: String,
}

/// The three overlay layers plus the revisions produced by the latest update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextLayers {
    pub locked: String,
    pub tentative: String,
    pub partial: String,
    pub revisions: Vec<Revision>,
}

#[derive(Debug, Clone)]
struct Pending {
    key: String,
    count: u8,
}

#[derive(Debug, Clone)]
struct Piece {
    key: String,
    units: Vec<Unit>,
    /// Exclusive index into the source unit slice.
    unit_end: usize,
    tentative: bool,
}

#[derive(Clone, Copy)]
enum Atom {
    Eq { old: usize, hyp: usize },
    Rep { old: usize, hyp: usize },
    Del { old: usize },
    Ins { hyp: usize },
}

struct OpenEdit {
    old_lo: usize,
    old_hi: usize,
    hyp_lo: usize,
    hyp_hi: usize,
}

enum Span {
    Eq {
        old: usize,
        hyp: usize,
    },
    Edit {
        old: Range<usize>,
        hyp: Range<usize>,
    },
}

#[derive(Debug, Clone)]
struct NativeSeg {
    id: u64,
    text: String,
    is_final: bool,
}

/// Pure aligner. One session uses either rolling hypotheses or native segments.
#[derive(Debug, Clone)]
pub struct StableAligner {
    confirm: u8,
    lookback_ms: u64,
    revision_enabled: bool,
    locked: Vec<Unit>,
    tentative: Vec<Unit>,
    partial: Vec<Unit>,
    last_hyp: Vec<Unit>,
    pending: Vec<Pending>,
    last_revisions: Vec<Revision>,
    native: Vec<NativeSeg>,
    use_native: bool,
    last_diff: Option<usize>,
    window: Option<(u64, u64)>,
}

impl StableAligner {
    /// `confirm` is `stream_revision_confirm` (default 2).
    /// `lookback_ms` is `stream_lookback_ms` (default 8000).
    pub fn new(confirm: u8, lookback_ms: u64) -> Self {
        Self {
            confirm,
            lookback_ms,
            revision_enabled: true,
            locked: Vec::new(),
            tentative: Vec::new(),
            partial: Vec::new(),
            last_hyp: Vec::new(),
            pending: Vec::new(),
            last_revisions: Vec::new(),
            native: Vec::new(),
            use_native: false,
            last_diff: None,
            window: None,
        }
    }

    /// When off, tentative text may only grow; replacements are kept as they were.
    pub fn set_revision_enabled(&mut self, on: bool) {
        self.revision_enabled = on;
        if !on {
            self.pending.clear();
        }
    }

    pub fn revision_enabled(&self) -> bool {
        self.revision_enabled
    }

    /// Latest audio time stamped on locked units. `0` when nothing is locked yet.
    pub fn locked_until_ms(&self) -> u64 {
        if self.use_native {
            return 0;
        }
        self.locked
            .iter()
            .filter_map(|unit| unit.t_ms)
            .max()
            .unwrap_or(0)
    }

    pub fn layers(&self) -> TextLayers {
        if self.use_native {
            let (locked, tentative, partial) = native_strings(&self.native);
            return TextLayers {
                locked,
                tentative,
                partial,
                revisions: self.last_revisions.clone(),
            };
        }
        TextLayers {
            locked: render(&self.locked),
            tentative: render(&self.tentative),
            partial: render(&self.partial),
            revisions: self.last_revisions.clone(),
        }
    }

    /// `locked + tentative + partial`, the live overlay string.
    pub fn stream_text(&self) -> String {
        let layers = self.layers();
        let mut text = layers.locked;
        text.push_str(&layers.tentative);
        text.push_str(&layers.partial);
        text
    }

    /// Paste uses the end-of-turn transcript. The live layers are left as they are.
    pub fn merge_final(&mut self, final_text: &str) -> String {
        self.last_diff = Some(char_distance(&self.stream_text(), final_text));
        final_text.to_string()
    }

    /// Character edits between the live layers and the last [`merge_final`] text.
    pub fn last_stream_diff_chars(&self) -> Option<usize> {
        self.last_diff
    }

    /// Fold a hypothesis that covers audio from `region_start_ms` onward.
    pub fn update(&mut self, units: Vec<Unit>, region_start_ms: u64) -> TextLayers {
        if !has_content(&units) {
            return self.layers();
        }
        self.use_native = false;
        let mut hyp = units;
        for unit in &mut hyp {
            if unit.t_ms.is_none() {
                unit.t_ms = Some(region_start_ms);
            }
        }
        let now = hyp
            .iter()
            .chain(self.tentative.iter())
            .chain(self.partial.iter())
            .filter_map(|u| u.t_ms)
            .max()
            .unwrap_or(region_start_ms);
        self.lock_by_age(now);

        let aligned = strip_locked_prefix(&hyp, &self.locked);
        if !has_content(&aligned) {
            self.last_revisions.clear();
            return self.layers();
        }

        let freeze_n = self
            .tentative
            .iter()
            .take_while(|u| matches!(u.t_ms, Some(t) if t < region_start_ms))
            .count();
        let frozen = self.tentative[..freeze_n].to_vec();
        let editable = self.tentative[freeze_n..].to_vec();
        let base_chars = render(&self.locked).chars().count() + render(&frozen).chars().count();
        let (edited, partial, revisions, pending) = realign(
            &editable,
            &self.partial,
            &aligned,
            &self.last_hyp,
            &self.pending,
            self.confirm,
            self.revision_enabled,
            base_chars,
        );
        let mut tentative = frozen;
        tentative.extend(edited);
        self.tentative = tentative;
        self.partial = partial;
        self.pending = pending;
        self.last_hyp = aligned;
        self.last_revisions = revisions;
        self.lock_sentences();
        self.layers()
    }

    /// Rolling decoders repeatedly transcribe overlapping audio. Retire only the
    /// part which has left that window, then revise the remaining tail in place.
    pub fn update_window(&mut self, mut units: Vec<Unit>, start: u64, end: u64) {
        if end <= start
            || !has_content(&units)
            || self.window.is_some_and(|(s, e)| start < s || end < e)
        {
            return;
        }
        let len = units.len() as u64;
        for (i, unit) in units.iter_mut().enumerate() {
            unit.t_ms
                .get_or_insert(start + (end - start) * i as u64 / len);
        }
        let mut previous = std::mem::take(&mut self.tentative);
        let tentative_len = previous.len();
        previous.append(&mut self.partial);
        let cut = match self.window {
            Some((_, old_end)) if start >= old_end => previous.len(),
            Some((s, _)) if start > s => window_cut(&previous, &units, start),
            _ => 0,
        };
        self.locked.extend_from_slice(&previous[..cut]);
        let old = &previous[cut..];
        let stable = tentative_len.saturating_sub(cut);
        let last = self
            .last_hyp
            .partition_point(|u| u.t_ms.unwrap_or(0) < start);
        if cut == previous.len() && !previous.is_empty() {
            self.pending.clear();
        }
        // Text from different windows has no separator supplied by the decoder.
        if let (Some(left), Some(right)) = (self.locked.last(), units.first()) {
            if left.text.ends_with(|c: char| c.is_ascii_alphanumeric())
                && right.text.starts_with(|c: char| c.is_ascii_alphanumeric())
            {
                self.locked.push(Unit {
                    text: " ".into(),
                    t_ms: Some(start),
                });
            }
        }
        let (tentative, partial, revisions, pending) = realign(
            &old[..stable],
            &old[stable..],
            &units,
            &self.last_hyp[last..],
            &self.pending,
            self.confirm,
            self.revision_enabled,
            self.locked.iter().map(|u| u.text.chars().count()).sum(),
        );
        self.tentative = tentative;
        self.partial = partial;
        self.last_revisions = revisions;
        self.pending = pending;
        self.last_hyp = units;
        self.window = Some((start, end));
    }

    /// Lock tentative units older than the lookback window.
    pub fn tick(&mut self, now_ms: u64) {
        if self.use_native || self.window.is_some() {
            return;
        }
        self.lock_by_age(now_ms);
        self.lock_sentences();
        self.last_revisions.clear();
    }

    /// Lock tentative units that started before a long pause.
    pub fn note_long_pause(&mut self, pause_start_ms: u64) {
        if self.use_native || self.window.is_some() {
            return;
        }
        self.lock_prefix(|u| matches!(u.t_ms, Some(t) if t < pause_start_ms));
        self.lock_sentences();
        self.last_revisions.clear();
    }

    /// Native `transcription.segment`: the same id replaces the whole segment.
    /// `is_final` locks that id; later events for it are ignored.
    pub fn apply_segment(&mut self, segment_id: u64, text: &str, is_final: bool) -> TextLayers {
        self.use_native = true;
        self.last_revisions.clear();
        if let Some(pos) = self.native.iter().position(|s| s.id == segment_id) {
            if self.native[pos].is_final {
                return self.layers();
            }
            let is_partial = pos + 1 == self.native.len();
            let old = self.native[pos].text.clone();
            let freeze = !is_partial && !self.revision_enabled;
            if !freeze {
                self.native[pos].text = text.to_string();
            }
            if is_final {
                self.native[pos].is_final = true;
            }
            let new_text = self.native[pos].text.clone();
            if !is_partial && old != new_text {
                let offset: usize = self.native[..pos]
                    .iter()
                    .map(|s| s.text.chars().count())
                    .sum();
                self.last_revisions = segment_revision(&old, &new_text, offset);
            }
            return self.layers();
        }
        self.native.push(NativeSeg {
            id: segment_id,
            text: text.to_string(),
            is_final,
        });
        self.layers()
    }

    fn lock_by_age(&mut self, now_ms: u64) {
        let lookback = self.lookback_ms;
        self.lock_prefix(|u| match u.t_ms {
            Some(t) => now_ms.saturating_sub(t) > lookback,
            None => false,
        });
    }

    fn lock_prefix(&mut self, mut pred: impl FnMut(&Unit) -> bool) {
        let k = self.tentative.iter().take_while(|u| pred(u)).count();
        if k == 0 {
            return;
        }
        let tail = self.tentative.split_off(k);
        self.locked.append(&mut self.tentative);
        self.tentative = tail;
    }

    fn lock_sentences(&mut self) {
        let Some(k) = self
            .tentative
            .iter()
            .rposition(|u| is_sentence_end(&u.text))
        else {
            return;
        };
        let tail = self.tentative.split_off(k + 1);
        self.locked.append(&mut self.tentative);
        self.tentative = tail;
    }
}

/// Chinese characters and ASCII words. Punctuation and whitespace are their own units.
pub fn tokenize(text: &str) -> Vec<Unit> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if is_han(c) {
            out.push(unit(c.to_string()));
            i += 1;
        } else if c.is_ascii_alphanumeric() || c == '\'' {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '\'') {
                i += 1;
            }
            out.push(unit(chars[start..i].iter().collect()));
        } else {
            out.push(unit(c.to_string()));
            i += 1;
        }
    }
    out
}

fn unit(text: String) -> Unit {
    Unit { text, t_ms: None }
}

/// Same ranges as `smartvoice_kb`'s private `is_han`.
fn is_han(c: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&c) || ('\u{3400}'..='\u{4dbf}').contains(&c)
}

fn is_sentence_end(text: &str) -> bool {
    matches!(text, "。" | "！" | "？" | "!" | "?" | "．")
}

fn norm_key(text: &str) -> String {
    let mut key = String::new();
    for c in text.chars() {
        if c.is_whitespace() || c == '\'' || is_ignorable(c) {
            continue;
        }
        for low in c.to_lowercase() {
            key.push(low);
        }
    }
    key
}

fn is_ignorable(c: char) -> bool {
    !c.is_alphanumeric() && !is_han(c)
}

fn has_content(units: &[Unit]) -> bool {
    units.iter().any(|u| !norm_key(&u.text).is_empty())
}

fn render(units: &[Unit]) -> String {
    let mut text = String::new();
    for unit in units {
        text.push_str(&unit.text);
    }
    text
}

fn pieces_from(units: &[Unit], tentative: bool) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut glue = Vec::new();
    for (i, unit) in units.iter().enumerate() {
        if norm_key(&unit.text).is_empty() {
            glue.push(unit.clone());
            continue;
        }
        let mut group = std::mem::take(&mut glue);
        group.push(unit.clone());
        out.push(Piece {
            key: norm_key(&unit.text),
            units: group,
            unit_end: i + 1,
            tentative,
        });
    }
    if !glue.is_empty() {
        if let Some(last) = out.last_mut() {
            last.units.extend(glue);
            last.unit_end = units.len();
        }
    }
    out
}

fn pieces_text(pieces: &[Piece]) -> String {
    let mut text = String::new();
    for piece in pieces {
        for unit in &piece.units {
            text.push_str(&unit.text);
        }
    }
    text
}

/// Timestamps without word alignment are estimates. Snap the acoustic cut to
/// nearby agreeing words when possible. Disjoint windows never use text overlap.
fn window_cut(previous: &[Unit], incoming: &[Unit], start_ms: u64) -> usize {
    let estimate = previous.partition_point(|u| u.t_ms.unwrap_or(0) < start_ms);
    let old = pieces_from(previous, false);
    let new = pieces_from(incoming, false);
    let expected = old.partition_point(|p| p.unit_end <= estimate);
    let radius = old.len().div_ceil(5).max(2);
    let mut best = None;
    for i in expected.saturating_sub(radius)..(expected + radius + 1).min(old.len()) {
        // The first decoded syllable can be clipped at a moving window edge.
        for skip in 0..=2.min(new.len()) {
            let matched = lcp_len(&old[(i + skip).min(old.len())..], &new[skip..]);
            if matched < 2 {
                continue;
            }
            let quality = (
                matched,
                std::cmp::Reverse(i.abs_diff(expected)),
                std::cmp::Reverse(skip),
            );
            if best.as_ref().is_none_or(|(score, _)| quality > *score) {
                best = Some((quality, i));
            }
        }
    }
    let kept = best.map_or(expected, |(_, i)| i);
    if kept == 0 {
        0
    } else {
        old[kept - 1].unit_end
    }
}

fn lcp_len(a: &[Piece], b: &[Piece]) -> usize {
    let mut n = 0;
    while n < a.len() && n < b.len() && a[n].key == b[n].key {
        n += 1;
    }
    n
}

fn proposal_key(old: &[Piece], new: &[Piece]) -> String {
    let mut key = String::new();
    for piece in old {
        key.push_str(&piece.key);
        key.push('\u{1}');
    }
    key.push('\u{2}');
    for piece in new {
        key.push_str(&piece.key);
        key.push('\u{1}');
    }
    key
}

fn strip_locked_prefix(hyp: &[Unit], locked: &[Unit]) -> Vec<Unit> {
    let locked_p = pieces_from(locked, true);
    let hyp_p = pieces_from(hyp, false);
    if locked_p.is_empty() || hyp_p.is_empty() {
        return hyp.to_vec();
    }
    let mut matched = 0;
    while matched < locked_p.len()
        && matched < hyp_p.len()
        && locked_p[matched].key == hyp_p[matched].key
    {
        matched += 1;
    }
    if matched == 0 {
        return hyp.to_vec();
    }
    let drop_n = if matched == locked_p.len() {
        locked_p.len()
    } else {
        locked_p.len().min(hyp_p.len())
    };
    drop_content_prefix(hyp, drop_n)
}

fn drop_content_prefix(units: &[Unit], n: usize) -> Vec<Unit> {
    if n == 0 {
        return units.to_vec();
    }
    let mut seen = 0;
    for (i, unit) in units.iter().enumerate() {
        if norm_key(&unit.text).is_empty() {
            continue;
        }
        seen += 1;
        if seen == n {
            return units[i + 1..].to_vec();
        }
    }
    Vec::new()
}

fn align_spans(old: &[Piece], hyp: &[Piece]) -> Vec<Span> {
    let n = old.len();
    let m = hyp.len();
    let mut dp = vec![vec![0i32; m + 1]; n + 1];
    for (i, row) in dp.iter_mut().enumerate().take(n + 1) {
        row[0] = i as i32;
    }
    for j in 0..=m {
        dp[0][j] = j as i32;
    }
    for i in 1..=n {
        for j in 1..=m {
            let sub_cost = if old[i - 1].key == hyp[j - 1].key {
                0
            } else {
                1
            };
            let sub = dp[i - 1][j - 1] + sub_cost;
            let del = dp[i - 1][j] + 1;
            let ins = dp[i][j - 1] + 1;
            dp[i][j] = sub.min(del).min(ins);
        }
    }
    let mut atoms = Vec::new();
    let mut i = n;
    let mut j = m;
    while i > 0 || j > 0 {
        if i > 0 && j > 0 {
            let sub_cost = if old[i - 1].key == hyp[j - 1].key {
                0
            } else {
                1
            };
            if dp[i][j] == dp[i - 1][j - 1] + sub_cost {
                if sub_cost == 0 {
                    atoms.push(Atom::Eq {
                        old: i - 1,
                        hyp: j - 1,
                    });
                } else {
                    atoms.push(Atom::Rep {
                        old: i - 1,
                        hyp: j - 1,
                    });
                }
                i -= 1;
                j -= 1;
                continue;
            }
        }
        if i > 0 && dp[i][j] == dp[i - 1][j] + 1 {
            atoms.push(Atom::Del { old: i - 1 });
            i -= 1;
            continue;
        }
        if j > 0 && dp[i][j] == dp[i][j - 1] + 1 {
            atoms.push(Atom::Ins { hyp: j - 1 });
            j -= 1;
            continue;
        }
        if i > 0 {
            atoms.push(Atom::Del { old: i - 1 });
            i -= 1;
        } else if j > 0 {
            atoms.push(Atom::Ins { hyp: j - 1 });
            j -= 1;
        }
    }
    atoms.reverse();
    coalesce(atoms)
}

fn coalesce(atoms: Vec<Atom>) -> Vec<Span> {
    let mut out = Vec::new();
    let mut open: Option<OpenEdit> = None;
    let mut next_old = 0;
    let mut next_hyp = 0;
    let flush = |open: &mut Option<OpenEdit>, out: &mut Vec<Span>| {
        if let Some(edit) = open.take() {
            out.push(Span::Edit {
                old: edit.old_lo..edit.old_hi,
                hyp: edit.hyp_lo..edit.hyp_hi,
            });
        }
    };
    let absorb = |open: &mut Option<OpenEdit>, a_lo, a_hi, b_lo, b_hi| {
        if let Some(edit) = open {
            edit.old_hi = edit.old_hi.max(a_hi);
            edit.hyp_hi = edit.hyp_hi.max(b_hi);
        } else {
            *open = Some(OpenEdit {
                old_lo: a_lo,
                old_hi: a_hi,
                hyp_lo: b_lo,
                hyp_hi: b_hi,
            });
        }
    };
    for atom in atoms {
        match atom {
            Atom::Eq { old, hyp } => {
                flush(&mut open, &mut out);
                out.push(Span::Eq { old, hyp });
                next_old = old + 1;
                next_hyp = hyp + 1;
            }
            Atom::Rep { old, hyp } => {
                absorb(&mut open, old, old + 1, hyp, hyp + 1);
                next_old = old + 1;
                next_hyp = hyp + 1;
            }
            Atom::Del { old } => {
                absorb(&mut open, old, old + 1, next_hyp, next_hyp);
                next_old = old + 1;
            }
            Atom::Ins { hyp } => {
                absorb(&mut open, next_old, next_old, hyp, hyp + 1);
                next_hyp = hyp + 1;
            }
        }
    }
    flush(&mut open, &mut out);
    out
}

#[allow(clippy::too_many_arguments)]
fn realign(
    editable: &[Unit],
    partial: &[Unit],
    hyp: &[Unit],
    last_hyp: &[Unit],
    pending: &[Pending],
    confirm: u8,
    revision_enabled: bool,
    base_chars: usize,
) -> (Vec<Unit>, Vec<Unit>, Vec<Revision>, Vec<Pending>) {
    let mut old_pieces = pieces_from(editable, true);
    old_pieces.extend(pieces_from(partial, false));
    let hyp_pieces = pieces_from(hyp, false);
    let agree = lcp_len(&hyp_pieces, &pieces_from(last_hyp, false));
    let spans = align_spans(&old_pieces, &hyp_pieces);

    let mut cursor = 0;
    let mut tent_out: Vec<Unit> = Vec::new();
    let mut revisions = Vec::new();
    let mut next_pending: Vec<Pending> = Vec::new();

    for span in spans {
        match span {
            Span::Eq { old, hyp: h } => {
                let promotable = old_pieces[old].tentative || h < agree;
                if !promotable {
                    break;
                }
                tent_out.extend(old_pieces[old].units.clone());
                cursor = hyp_pieces[h].unit_end;
            }
            Span::Edit { old, hyp: h } => {
                let any_tent = old.clone().any(|i| old_pieces[i].tentative);
                let old_slice = &old_pieces[old.clone()];
                let new_slice = &hyp_pieces[h.clone()];
                let old_text = pieces_text(old_slice);
                let new_text = pieces_text(new_slice);
                if any_tent && old_text != new_text {
                    let keep_old = if !revision_enabled {
                        true
                    } else {
                        let key = proposal_key(old_slice, new_slice);
                        let prev = next_pending
                            .iter()
                            .chain(pending.iter())
                            .find(|p| p.key == key)
                            .map(|p| p.count)
                            .unwrap_or(0);
                        let count = prev.saturating_add(1);
                        if count >= confirm.max(1) {
                            emit_revision(
                                &mut revisions,
                                &tent_out,
                                base_chars,
                                &old_text,
                                &new_text,
                            );
                            for piece in new_slice {
                                tent_out.extend(piece.units.clone());
                            }
                            false
                        } else {
                            if let Some(slot) = next_pending.iter_mut().find(|p| p.key == key) {
                                slot.count = count;
                            } else {
                                next_pending.push(Pending { key, count });
                            }
                            true
                        }
                    };
                    if keep_old {
                        for piece in old_slice {
                            tent_out.extend(piece.units.clone());
                        }
                    }
                    if let Some(last) = h.end.checked_sub(1) {
                        cursor = hyp_pieces[last].unit_end;
                    }
                } else if any_tent {
                    for piece in old_slice {
                        tent_out.extend(piece.units.clone());
                    }
                    if let Some(last) = h.end.checked_sub(1) {
                        cursor = hyp_pieces[last].unit_end;
                    }
                } else if h.is_empty() {
                    // Unstable partial disappeared. That is not a revision.
                } else if h.start < agree {
                    for piece in new_slice {
                        tent_out.extend(piece.units.clone());
                    }
                    cursor = hyp_pieces[h.end - 1].unit_end;
                } else {
                    break;
                }
            }
        }
    }
    let partial_out = if cursor < hyp.len() {
        hyp[cursor..].to_vec()
    } else {
        Vec::new()
    };
    (tent_out, partial_out, revisions, next_pending)
}

fn emit_revision(
    revisions: &mut Vec<Revision>,
    tent_out: &[Unit],
    base_chars: usize,
    old_text: &str,
    new_text: &str,
) {
    if old_text.is_empty() || old_text == new_text {
        return;
    }
    let mut start = base_chars
        + tent_out
            .iter()
            .map(|u| u.text.chars().count())
            .sum::<usize>();
    let mut old = old_text.to_string();
    let mut new = new_text.to_string();
    if let Some((prev_start, prev_old, prev_new)) = expand_han_bigram(start, &old, &new, tent_out) {
        if prev_start >= base_chars {
            start = prev_start;
            old = prev_old;
            new = prev_new;
        }
    }
    let end = start + old.chars().count();
    revisions.push(Revision {
        start,
        end,
        old,
        new,
    });
}

/// A one-character Han substitution is reported with the previous character,
/// so 付→富 inside 今天通付 is the [2, 4) span 通付→通富 from §7.6.
fn expand_han_bigram(
    start: usize,
    old: &str,
    new: &str,
    tent_out: &[Unit],
) -> Option<(usize, String, String)> {
    let mut old_chars = old.chars();
    let mut new_chars = new.chars();
    let (Some(oc), None) = (old_chars.next(), old_chars.next()) else {
        return None;
    };
    let (Some(nc), None) = (new_chars.next(), new_chars.next()) else {
        return None;
    };
    if !is_han(oc) || !is_han(nc) {
        return None;
    }
    let prev = tent_out.last()?;
    let mut prev_chars = prev.text.chars();
    let (Some(pc), None) = (prev_chars.next(), prev_chars.next()) else {
        return None;
    };
    if !is_han(pc) || start < prev.text.chars().count() {
        return None;
    }
    let mut expanded_old = prev.text.clone();
    expanded_old.push_str(old);
    let mut expanded_new = prev.text.clone();
    expanded_new.push_str(new);
    Some((
        start - prev.text.chars().count(),
        expanded_old,
        expanded_new,
    ))
}

fn segment_revision(old: &str, new: &str, offset: usize) -> Vec<Revision> {
    let Some((local, _, old_span, new_span)) = changed_span(old, new) else {
        return Vec::new();
    };
    let mut start = offset + local;
    let mut old_span = old_span;
    let mut new_span = new_span;
    let prefix: String = old.chars().take(local).collect();
    let prefix_units = tokenize(&prefix);
    if let Some((prev_start, prev_old, prev_new)) =
        expand_han_bigram(start, &old_span, &new_span, &prefix_units)
    {
        if prev_start >= offset {
            start = prev_start;
            old_span = prev_old;
            new_span = prev_new;
        }
    }
    vec![Revision {
        start,
        end: start + old_span.chars().count(),
        old: old_span,
        new: new_span,
    }]
}

fn changed_span(old: &str, new: &str) -> Option<(usize, usize, String, String)> {
    let old_chars: Vec<char> = old.chars().collect();
    let new_chars: Vec<char> = new.chars().collect();
    let mut pre = 0;
    while pre < old_chars.len() && pre < new_chars.len() && old_chars[pre] == new_chars[pre] {
        pre += 1;
    }
    let mut old_end = old_chars.len();
    let mut new_end = new_chars.len();
    while old_end > pre && new_end > pre && old_chars[old_end - 1] == new_chars[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }
    if pre == old_chars.len() && pre == new_chars.len() {
        return None;
    }
    Some((
        pre,
        old_end,
        old_chars[pre..old_end].iter().collect(),
        new_chars[pre..new_end].iter().collect(),
    ))
}

fn native_strings(segs: &[NativeSeg]) -> (String, String, String) {
    let mut i = 0;
    let mut locked = String::new();
    while i < segs.len() && segs[i].is_final {
        locked.push_str(&segs[i].text);
        i += 1;
    }
    let rest = &segs[i..];
    if rest.is_empty() {
        return (locked, String::new(), String::new());
    }
    if rest.last().is_some_and(|s| !s.is_final) {
        let partial = rest.last().map(|s| s.text.clone()).unwrap_or_default();
        let mut tentative = String::new();
        for seg in &rest[..rest.len() - 1] {
            tentative.push_str(&seg.text);
        }
        (locked, tentative, partial)
    } else {
        let mut tentative = String::new();
        for seg in rest {
            tentative.push_str(&seg.text);
        }
        (locked, tentative, String::new())
    }
}

pub(crate) fn char_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hyp(text: &str) -> Vec<Unit> {
        tokenize(text)
    }

    fn at(text: &str, t_ms: u64) -> Vec<Unit> {
        let mut units = tokenize(text);
        for unit in &mut units {
            unit.t_ms = Some(t_ms);
        }
        units
    }

    #[test]
    fn later_frames_correct_earlier_text() {
        let mut a = StableAligner::new(2, 8_000);
        a.update(hyp("今天通付"), 0);
        a.update(hyp("今天通付微电发布"), 0);
        assert_eq!(a.layers().tentative, "今天通付");
        let l = a.update(hyp("今天通富微电发布了"), 0);
        assert!(l.revisions.is_empty()); // 只计数 1/2
        assert_eq!(l.tentative, "今天通付");
        assert_eq!(l.partial, "微电发布了");
        let l = a.update(hyp("今天通富微电发布了三季"), 0);
        assert_eq!(l.revisions[0].old, "通付");
        assert_eq!(l.revisions[0].new, "通富");
        assert_eq!(l.revisions[0].start, 2);
        assert_eq!(l.revisions[0].end, 4);
        assert!(l.tentative.starts_with("今天通富微电发布"));
        assert_eq!(l.partial, "三季");
    }

    #[test]
    fn overlapping_audio_is_revised_but_separately_spoken_repetition_survives() {
        let mut a = StableAligner::new(2, 8000);
        a.update_window(hyp("先看目录再打开"), 0, 6000);
        a.update_window(hyp("目录再打开文件"), 2000, 8000);
        assert_eq!(a.stream_text(), "先看目录再打开文件");
        a.update_window(hyp("目录再打开文件"), 2000, 8000);
        assert_eq!(a.stream_text(), "先看目录再打开文件");
        a.update_window(hyp("再打开文件"), 9000, 12000);
        assert_eq!(a.stream_text(), "先看目录再打开文件再打开文件");
        a.update_window(hyp("过时"), 1000, 4500);
        assert_eq!(a.stream_text(), "先看目录再打开文件再打开文件");
    }

    #[test]
    fn prefix_growth_has_no_revision() {
        let mut a = StableAligner::new(2, 8_000);
        let l = a.update(hyp("今天"), 0);
        assert!(l.revisions.is_empty());
        assert_eq!(l.partial, "今天");
        let l = a.update(hyp("今天通"), 0);
        assert!(l.revisions.is_empty());
        assert_eq!(l.tentative, "今天");
        assert_eq!(l.partial, "通");
        let l = a.update(hyp("今天通富"), 0);
        assert!(l.revisions.is_empty());
        assert_eq!(l.tentative, "今天通");
        assert_eq!(l.partial, "富");
    }

    #[test]
    fn flip_flop_does_not_replace() {
        let mut a = StableAligner::new(2, 8_000);
        for text in ["通付", "通富", "通付", "通富"] {
            let l = a.update(hyp(text), 0);
            assert!(l.revisions.is_empty(), "{text}");
        }
        // 通 is stable across every frame. 付/富 never gets two agreeing looks,
        // so it stays in partial and is not committed.
        assert_eq!(a.layers().tentative, "通");
        assert_eq!(a.layers().partial, "富");
    }

    #[test]
    fn flip_flop_resets_the_confirm_count() {
        let mut a = StableAligner::new(2, 8_000);
        a.update(hyp("通付"), 0);
        a.update(hyp("通付"), 0);
        assert_eq!(a.layers().tentative, "通付");
        let l = a.update(hyp("通富"), 0);
        assert!(l.revisions.is_empty());
        assert_eq!(l.tentative, "通付");
        let l = a.update(hyp("通付"), 0);
        assert!(l.revisions.is_empty());
        assert_eq!(l.tentative, "通付");
        let l = a.update(hyp("通富"), 0);
        assert!(l.revisions.is_empty());
        assert_eq!(l.tentative, "通付");
        let l = a.update(hyp("通富"), 0);
        assert_eq!(l.revisions[0].old, "通付");
        assert_eq!(l.tentative, "通富");
    }

    #[test]
    fn tail_jitter_does_not_rewrite_the_stable_head() {
        let mut a = StableAligner::new(2, 8_000);
        a.update(hyp("今天天气"), 0);
        a.update(hyp("今天天气很好"), 0);
        assert_eq!(a.layers().tentative, "今天天气");
        let l = a.update(hyp("今天天气不错"), 0);
        assert!(l.revisions.is_empty());
        assert_eq!(l.tentative, "今天天气");
        assert_eq!(l.partial, "不错");
        for tail in ["天", "今", "好", "天"] {
            let l = a.update(hyp(&format!("今天天气{tail}")), 0);
            assert!(l.revisions.is_empty(), "{tail}");
            assert_eq!(l.tentative, "今天天气");
        }
    }

    #[test]
    fn revision_past_lookback_is_not_applied() {
        let mut a = StableAligner::new(2, 8_000);
        a.update(at("今天通付", 0), 0);
        a.update(at("今天通付", 0), 0);
        assert_eq!(a.layers().tentative, "今天通付");
        a.tick(8_000);
        assert_eq!(a.layers().locked, "");
        a.tick(8_001);
        assert_eq!(a.layers().locked, "今天通付");
        assert_eq!(a.layers().tentative, "");
        let l = a.update(at("今天通富", 9_000), 9_000);
        assert_eq!(l.locked, "今天通付");
        assert!(l.revisions.is_empty());
        assert_eq!(l.tentative, "");
        assert_eq!(l.partial, "");
    }

    #[test]
    fn long_pause_locks_units_before_the_pause() {
        let mut a = StableAligner::new(2, 8_000);
        let mut units = tokenize("今天天气");
        for (i, unit) in units.iter_mut().enumerate() {
            unit.t_ms = Some(if i < 2 { 1_000 } else { 7_000 });
        }
        a.update(units.clone(), 1_000);
        a.update(units, 1_000);
        assert_eq!(a.layers().tentative, "今天天气");
        a.note_long_pause(5_000);
        assert_eq!(a.layers().locked, "今天");
        assert_eq!(a.layers().tentative, "天气");
        let l = a.update(at("今晚", 1_000), 1_000);
        assert_eq!(l.locked, "今天");
        assert!(l.revisions.iter().all(|r| !r.old.contains('今')));
    }

    #[test]
    fn punctuation_and_case_are_equal() {
        let mut a = StableAligner::new(2, 8_000);
        a.update(hyp("pilotdeck，"), 0);
        a.update(hyp("pilotdeck，"), 0);
        assert_eq!(a.layers().tentative, "pilotdeck，");
        let l = a.update(hyp("PilotDeck"), 0);
        assert!(l.revisions.is_empty());
        assert_eq!(l.tentative, "pilotdeck，");
        assert_eq!(l.locked, "");
    }

    #[test]
    fn sentence_punctuation_locks_and_comma_does_not() {
        let mut a = StableAligner::new(2, 8_000);
        a.update(hyp("你好。下一句"), 0);
        assert_eq!(a.layers().locked, "");
        let l = a.update(hyp("你好。下一句"), 0);
        assert_eq!(l.locked, "你好。");
        assert_eq!(l.tentative, "下一句");
        assert!(l.revisions.is_empty());
    }

    #[test]
    fn chinese_english_word_merge_waits_for_confirm() {
        let mut a = StableAligner::new(2, 8_000);
        a.update(hyp("用 Pilot Deck 打开"), 0);
        a.update(hyp("用 Pilot Deck 打开"), 0);
        assert!(a.layers().tentative.contains("Pilot Deck"));
        let l = a.update(hyp("用 PilotDeck 打开"), 0);
        assert!(l.revisions.is_empty());
        assert!(l.tentative.contains("Pilot Deck"));
        let l = a.update(hyp("用 PilotDeck 打开"), 0);
        assert!(l.revisions.iter().any(|r| {
            r.old.contains("Pilot") && r.old.contains("Deck") && r.new.contains("PilotDeck")
        }));
        assert!(l.tentative.contains("PilotDeck"));
        assert!(!l.tentative.contains("Pilot Deck"));
    }

    #[test]
    fn hallucination_tail_is_deleted_after_two_confirms() {
        let mut a = StableAligner::new(2, 8_000);
        a.update(hyp("你好谢谢观看"), 0);
        a.update(hyp("你好谢谢观看"), 0);
        assert_eq!(a.layers().tentative, "你好谢谢观看");
        let l = a.update(hyp("你好"), 0);
        assert!(l.revisions.is_empty());
        assert_eq!(l.tentative, "你好谢谢观看");
        let l = a.update(hyp("你好"), 0);
        assert_eq!(l.revisions.len(), 1);
        assert_eq!(l.revisions[0].old, "谢谢观看");
        assert_eq!(l.revisions[0].new, "");
        assert_eq!(l.tentative, "你好");
    }

    #[test]
    fn empty_hypothesis_keeps_state() {
        let mut a = StableAligner::new(2, 8_000);
        a.update(hyp("今天"), 0);
        a.update(hyp("今天"), 0);
        let before = a.layers();
        let l = a.update(Vec::new(), 0);
        assert_eq!(l.tentative, before.tentative);
        assert_eq!(l.partial, before.partial);
        let l = a.update(hyp("今天好"), 0);
        assert!(l.revisions.is_empty());
        assert_eq!(l.tentative, "今天");
        assert_eq!(l.partial, "好");
    }

    #[test]
    fn merge_final_returns_the_end_of_turn_text() {
        let mut a = StableAligner::new(2, 8_000);
        a.update(hyp("通付"), 0);
        a.update(hyp("通付"), 0);
        assert_eq!(a.stream_text(), "通付");
        assert_eq!(a.merge_final("通富微电"), "通富微电");
        assert_eq!(a.stream_text(), "通付");
        assert!(a.last_stream_diff_chars().unwrap() >= 1);
    }

    #[test]
    fn revision_toggle_off_freezes_tentative_text() {
        let mut a = StableAligner::new(2, 8_000);
        a.set_revision_enabled(false);
        assert!(!a.revision_enabled());
        a.update(hyp("今天通付"), 0);
        a.update(hyp("今天通付微电发布"), 0);
        assert_eq!(a.layers().tentative, "今天通付");
        let l = a.update(hyp("今天通富微电发布了"), 0);
        assert!(l.revisions.is_empty());
        let l = a.update(hyp("今天通富微电发布了三季"), 0);
        assert!(l.revisions.is_empty());
        assert!(l.tentative.starts_with("今天通付"));
        assert!(!l.tentative.contains("通富"));
        assert!(l.partial == "三季" || l.tentative.contains("微电发布"));
    }

    #[test]
    fn native_segments_replace_by_id_and_final_locks() {
        let mut a = StableAligner::new(2, 8_000);
        let l = a.apply_segment(0, "今天通付", false);
        assert_eq!(l.partial, "今天通付");
        assert!(l.revisions.is_empty());
        let l = a.apply_segment(0, "今天通富", false);
        assert_eq!(l.partial, "今天通富");
        assert!(l.revisions.is_empty());
        let l = a.apply_segment(1, "发布", false);
        assert_eq!(l.tentative, "今天通富");
        assert_eq!(l.partial, "发布");
        assert!(l.revisions.is_empty());
        let l = a.apply_segment(0, "今天通付", false);
        assert_eq!(l.tentative, "今天通付");
        assert_eq!(l.partial, "发布");
        assert_eq!(l.revisions.len(), 1);
        assert_eq!(l.revisions[0].old, "通富");
        assert_eq!(l.revisions[0].new, "通付");
        assert_eq!(l.revisions[0].start, 2);
        assert_eq!(l.revisions[0].end, 4);
        let l = a.apply_segment(0, "今天通付", true);
        assert_eq!(l.locked, "今天通付");
        assert_eq!(l.partial, "发布");
        let l = a.apply_segment(0, "今天通富微电", false);
        assert_eq!(l.locked, "今天通付");
        assert!(l.revisions.is_empty());
        let l = a.apply_segment(2, "了", false);
        assert_eq!(a.stream_text(), "今天通付发布了");
        assert_eq!(l.locked, "今天通付");
        assert_eq!(l.tentative, "发布");
        assert_eq!(l.partial, "了");
    }

    #[test]
    fn native_revision_toggle_freezes_tentative_segments() {
        let mut a = StableAligner::new(2, 8_000);
        a.set_revision_enabled(false);
        a.apply_segment(0, "今天通付", false);
        a.apply_segment(1, "发布", false);
        let l = a.apply_segment(0, "今天通富", false);
        assert_eq!(l.tentative, "今天通付");
        assert!(l.revisions.is_empty());
        let l = a.apply_segment(1, "发布了", false);
        assert_eq!(l.partial, "发布了");
        assert_eq!(l.tentative, "今天通付");
        let l = a.apply_segment(2, "三季", false);
        assert_eq!(l.tentative, "今天通付发布了");
        assert_eq!(l.partial, "三季");
        assert!(l.revisions.is_empty());
    }
}
