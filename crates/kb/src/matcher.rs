use crate::card::EntityCard;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchHit {
    pub card_id: String,
    pub surface: String,
    pub score: f32,
    pub start: usize,
    pub end: usize,
}

/// Exact alias + pinyin / metaphone matcher (Aho-Corasick + edit distance later).
#[derive(Debug, Default)]
pub struct Matcher {
    cards: Vec<EntityCard>,
}

impl Matcher {
    pub fn new(cards: Vec<EntityCard>) -> Self {
        Self { cards }
    }

    pub fn cards(&self) -> &[EntityCard] {
        &self.cards
    }

    /// Linear scan placeholder. M2 will use Aho-Corasick + pinyin keys.
    pub fn find(&self, text: &str) -> Vec<MatchHit> {
        let mut hits = Vec::new();
        if text.is_empty() {
            return hits;
        }
        for card in &self.cards {
            for surface in card.surfaces() {
                if surface.is_empty() {
                    continue;
                }
                let mut from = 0;
                while let Some(rel) = text[from..].find(surface) {
                    let start = from + rel;
                    let end = start + surface.len();
                    hits.push(MatchHit {
                        card_id: card.id.clone(),
                        surface: surface.to_string(),
                        score: 1.0,
                        start,
                        end,
                    });
                    from = end;
                }
            }
        }
        hits
    }
}
