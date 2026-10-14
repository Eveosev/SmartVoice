//! Local encrypted storage.
//!
//! SQLCipher database; key in the OS keyring. Schema covers history, KB cards,
//! edits, and retention. Real rusqlite/SQLCipher bindings land in M0/M2.

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("not opened")]
    NotOpened,
    #[error("migration failed: {0}")]
    Migration(String),
    #[error("io: {0}")]
    Io(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryRecord {
    pub id: String,
    pub mode: String,
    pub transcript: String,
    pub refined_text: String,
    pub duration_ms: u64,
    pub audio_path: Option<String>,
}

#[derive(Debug, Default)]
pub struct Database {
    opened: bool,
    version: u32,
}

impl Database {
    pub fn open_in_memory() -> Result<Self, StorageError> {
        let mut db = Self {
            opened: true,
            version: 0,
        };
        db.migrate()?;
        Ok(db)
    }

    pub fn migrate(&mut self) -> Result<(), StorageError> {
        if !self.opened {
            return Err(StorageError::NotOpened);
        }
        self.version = SCHEMA_VERSION;
        Ok(())
    }

    pub fn schema_version(&self) -> u32 {
        self.version
    }

    pub fn schema_sql() -> &'static str {
        include_str!("../schema/0001_init.sql")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrate_sets_version() {
        let db = Database::open_in_memory().unwrap();
        assert_eq!(db.schema_version(), SCHEMA_VERSION);
        assert!(Database::schema_sql().contains("entity_card"));
    }
}
