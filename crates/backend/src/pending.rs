//! Audio held while a user-supplied backend is down.
//!
//! The cap is `pending_max_items` (default 20). The oldest file is removed
//! when a new recording arrives past the cap. Callers insert a history row
//! for each item and do not paste it.

use std::collections::VecDeque;
use std::path::PathBuf;

use uuid::Uuid;

use smartvoice_audio::{write_wav, AudioChunk};

use crate::error::ErrorCode;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingItem {
    pub id: String,
    pub history_id: String,
    pub path: PathBuf,
    pub duration_ms: u64,
    pub last_error: ErrorCode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushOutcome {
    pub item: PendingItem,
    pub dropped_history_ids: Vec<String>,
}

#[derive(Debug)]
pub struct PendingQueue {
    dir: PathBuf,
    max: usize,
    items: VecDeque<PendingItem>,
}

impl PendingQueue {
    pub fn new(dir: impl Into<PathBuf>, max: usize) -> Self {
        Self {
            dir: dir.into(),
            max: max.max(1),
            items: VecDeque::new(),
        }
    }

    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[allow(dead_code)]
    pub fn items(&self) -> &VecDeque<PendingItem> {
        &self.items
    }

    pub fn push(&mut self, audio: &AudioChunk, history_id: &str, code: ErrorCode) -> PushOutcome {
        let _ = std::fs::create_dir_all(&self.dir);
        let mut dropped_history_ids = Vec::new();
        while self.items.len() >= self.max {
            if let Some(old) = self.items.pop_front() {
                let _ = std::fs::remove_file(&old.path);
                dropped_history_ids.push(old.history_id);
            } else {
                break;
            }
        }
        let id = Uuid::new_v4().to_string();
        let path = self.dir.join(format!("{id}.wav"));
        if write_wav(&path, audio).is_err() {
            // Keep the samples addressable even if the disk write fails.
            let _ = std::fs::remove_file(&path);
        }
        let item = PendingItem {
            id,
            history_id: history_id.to_string(),
            path,
            duration_ms: audio.duration_ms(),
            last_error: code,
        };
        self.items.push_back(item.clone());
        PushOutcome {
            item,
            dropped_history_ids,
        }
    }

    pub fn drain(&mut self) -> Vec<PendingItem> {
        self.items.drain(..).collect()
    }

    pub fn requeue(&mut self, item: PendingItem) {
        self.items.push_front(item);
    }

    #[allow(dead_code)]
    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    pub fn take_history(&mut self, history_id: &str) -> Option<PendingItem> {
        let pos = self
            .items
            .iter()
            .position(|item| item.history_id == history_id)?;
        self.items.remove(pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk() -> AudioChunk {
        AudioChunk {
            sample_rate_hz: 16_000,
            channels: 1,
            pcm: vec![0, 1, -1, 2],
        }
    }

    fn scratch() -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "sv-pending-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn queue_keeps_the_newest_twenty_and_deletes_the_oldest_file() {
        let root = scratch();
        let mut queue = PendingQueue::new(&root, 20);
        let mut first_path = None;
        let mut first_history = None;
        for index in 0..21 {
            let outcome = queue.push(&chunk(), &format!("h{index}"), ErrorCode::Connect);
            if index == 0 {
                first_path = Some(outcome.item.path.clone());
                first_history = Some(outcome.item.history_id.clone());
            }
            if index == 20 {
                assert_eq!(
                    outcome.dropped_history_ids,
                    vec![first_history.clone().unwrap()]
                );
            }
        }
        assert_eq!(queue.len(), 20);
        assert!(!queue.items().iter().any(|item| item.history_id == "h0"));
        assert!(queue.items().iter().any(|item| item.history_id == "h20"));
        let path = first_path.unwrap();
        assert!(!path.exists());
        assert!(queue.items().front().unwrap().path.exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
