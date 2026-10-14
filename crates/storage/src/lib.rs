//! Local storage: SQLite history + JSON settings.
//!
//! SQLCipher (LOCAL_PLAN) is deferred; M0/M1 use bundled rusqlite.

use std::fs;
use std::path::Path;

use rusqlite::{params, Connection};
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
    #[error("db: {0}")]
    Db(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryRecord {
    pub id: String,
    pub mode: String,
    pub transcript: String,
    pub refined_text: String,
    pub duration_ms: u64,
    pub audio_path: Option<String>,
    pub model: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub hotkey: String,
    pub hold_to_talk: bool,
    pub model_id: String,
    pub mic_device_id: Option<String>,
    pub language: Option<String>,
    /// Optional extra search directory for ggml weights (not the download dest).
    #[serde(default)]
    pub models_dir: Option<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            hotkey: "RightAlt".into(),
            hold_to_talk: true,
            model_id: "whisper-base".into(),
            mic_device_id: None,
            language: Some("zh".into()),
            models_dir: None,
        }
    }
}

impl AppSettings {
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), StorageError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| StorageError::Io(e.to_string()))?;
        }
        let json =
            serde_json::to_string_pretty(self).map_err(|e| StorageError::Io(e.to_string()))?;
        fs::write(path, json).map_err(|e| StorageError::Io(e.to_string()))
    }
}

pub struct Database {
    conn: Connection,
    version: u32,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| StorageError::Io(e.to_string()))?;
        }
        let conn = Connection::open(path).map_err(|e| StorageError::Db(e.to_string()))?;
        let mut db = Self { conn, version: 0 };
        db.migrate()?;
        Ok(db)
    }

    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory().map_err(|e| StorageError::Db(e.to_string()))?;
        let mut db = Self { conn, version: 0 };
        db.migrate()?;
        Ok(db)
    }

    pub fn migrate(&mut self) -> Result<(), StorageError> {
        self.conn
            .execute_batch(Self::schema_sql())
            .map_err(|e| StorageError::Migration(e.to_string()))?;
        self.conn
            .execute(
                "INSERT OR REPLACE INTO meta(key, value) VALUES ('schema_version', ?1)",
                params![SCHEMA_VERSION.to_string()],
            )
            .map_err(|e| StorageError::Migration(e.to_string()))?;
        self.version = SCHEMA_VERSION;
        Ok(())
    }

    pub fn schema_version(&self) -> u32 {
        self.version
    }

    pub fn schema_sql() -> &'static str {
        include_str!("../schema/0001_init.sql")
    }

    pub fn insert_history(&self, rec: &HistoryRecord) -> Result<(), StorageError> {
        self.conn
            .execute(
                "INSERT INTO history
                    (id, mode, transcript, refined_text, duration_ms, audio_path, model, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    rec.id,
                    rec.mode,
                    rec.transcript,
                    rec.refined_text,
                    rec.duration_ms as i64,
                    rec.audio_path,
                    rec.model,
                    rec.created_at
                ],
            )
            .map_err(|e| StorageError::Db(e.to_string()))?;
        Ok(())
    }

    pub fn list_history(&self, limit: u32) -> Result<Vec<HistoryRecord>, StorageError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, mode, transcript, refined_text, duration_ms, audio_path, model, created_at
                 FROM history ORDER BY created_at DESC LIMIT ?1",
            )
            .map_err(|e| StorageError::Db(e.to_string()))?;
        let rows = stmt
            .query_map(params![limit as i64], |row| {
                Ok(HistoryRecord {
                    id: row.get(0)?,
                    mode: row.get(1)?,
                    transcript: row.get(2)?,
                    refined_text: row.get(3)?,
                    duration_ms: row.get::<_, i64>(4)? as u64,
                    audio_path: row.get(5)?,
                    model: row.get(6)?,
                    created_at: row.get(7)?,
                })
            })
            .map_err(|e| StorageError::Db(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| StorageError::Db(e.to_string()))?);
        }
        Ok(out)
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
        assert!(Database::schema_sql().contains("CREATE TABLE IF NOT EXISTS history"));
    }

    #[test]
    fn history_roundtrip() {
        let db = Database::open_in_memory().unwrap();
        let rec = HistoryRecord {
            id: "h1".into(),
            mode: "voice_transcript".into(),
            transcript: "hello".into(),
            refined_text: "hello".into(),
            duration_ms: 1200,
            audio_path: None,
            model: Some("whisper-tiny".into()),
            created_at: 1_700_000_000,
        };
        db.insert_history(&rec).unwrap();
        let list = db.list_history(10).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].transcript, "hello");
    }

    #[test]
    fn settings_roundtrip() {
        let path = std::env::temp_dir().join(format!("sv-settings-{}.json", std::process::id()));
        let s = AppSettings {
            hotkey: "F8".into(),
            model_id: "whisper-tiny".into(),
            models_dir: Some("/tmp/sv-models".into()),
            ..AppSettings::default()
        };
        s.save(&path).unwrap();
        let loaded = AppSettings::load(&path);
        assert_eq!(loaded.hotkey, "F8");
        assert_eq!(loaded.model_id, "whisper-tiny");
        assert_eq!(loaded.language.as_deref(), Some("zh"));
        assert_eq!(loaded.models_dir.as_deref(), Some("/tmp/sv-models"));
        let _ = std::fs::remove_file(&path);
    }
}
