//! Auto-learn misrecognitions from user edits (local only).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Correction {
    pub wrong: String,
    pub right: String,
    pub history_id: Option<String>,
    pub accepted: bool,
}

#[derive(Debug, Default)]
pub struct AutoLearn {
    pending: Vec<Correction>,
}

impl AutoLearn {
    pub fn new() -> Self {
        Self::default()
    }

    /// Word-level diff placeholder. Real impl in M2/M5.
    pub fn suggest_from_edit(&mut self, original: &str, edited: &str) -> Option<Correction> {
        if original == edited || edited.is_empty() {
            return None;
        }
        let c = Correction {
            wrong: original.to_string(),
            right: edited.to_string(),
            history_id: None,
            accepted: false,
        };
        self.pending.push(c.clone());
        Some(c)
    }

    pub fn pending(&self) -> &[Correction] {
        &self.pending
    }
}
