//! Local storage: SQLite history + JSON settings.
//!
//! The database stays a normal SQLite file unless `encrypt_local_data` is on.
//! Turning it on runs `sqlcipher_export` into a new file, verifies it, then
//! swaps. The key is random and stored only in the OS keychain.

mod crypto;

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use crypto::{is_plaintext_sqlite, KeyStore, MemoryKeyStore, OsKeyStore};

pub const SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("not opened")]
    NotOpened,
    #[error("{0}")]
    Migration(String),
    #[error("io: {0}")]
    Io(String),
    #[error("db: {0}")]
    Db(String),
    /// Keychain / secret-service / credential-manager failure. The database
    /// file is left unchanged.
    #[error("{0}")]
    Keychain(String),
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
    /// SQLCipher at rest. Default off: the file stays plaintext SQLite.
    #[serde(default)]
    pub encrypt_local_data: bool,
    /// Weight entity correction by whisper token probability. Default off.
    #[serde(default)]
    pub asr_confidence_weighting: bool,
    /// Base fuzzy-match similarity (0–1). Low-confidence spans subtract
    /// `asr_low_conf_fuzzy_delta` from this.
    #[serde(default = "default_fuzzy_threshold")]
    pub asr_fuzzy_threshold: f32,
    /// Spans whose mean token probability is below this are "low confidence".
    #[serde(default = "default_low_conf_below")]
    pub asr_low_conf_below: f32,
    /// How much to lower the fuzzy threshold for a low-confidence span.
    #[serde(default = "default_low_conf_delta")]
    pub asr_low_conf_fuzzy_delta: f32,
    /// Optional local LLM polish. Default off: transcript is pasted as-is.
    #[serde(default)]
    pub polish_enabled: bool,
    #[serde(default = "default_polish_endpoint")]
    pub polish_endpoint: String,
    #[serde(default = "default_polish_model")]
    pub polish_model: String,
    /// Seconds, clamped to 1–10 when saved.
    #[serde(default = "default_polish_timeout")]
    pub polish_timeout_secs: u32,
    #[serde(default = "default_polish_temperature")]
    pub polish_temperature: f32,
    /// `light_polish` or `entity_spelling`.
    #[serde(default = "default_polish_mode")]
    pub polish_mode: String,
}

fn default_fuzzy_threshold() -> f32 {
    0.75
}
fn default_low_conf_below() -> f32 {
    0.6
}
fn default_low_conf_delta() -> f32 {
    0.10
}
fn default_polish_endpoint() -> String {
    "http://127.0.0.1:11434/v1".into()
}
fn default_polish_model() -> String {
    "qwen2.5:3b".into()
}
fn default_polish_timeout() -> u32 {
    3
}
fn default_polish_temperature() -> f32 {
    0.2
}
fn default_polish_mode() -> String {
    "light_polish".into()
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
            encrypt_local_data: false,
            asr_confidence_weighting: false,
            asr_fuzzy_threshold: default_fuzzy_threshold(),
            asr_low_conf_below: default_low_conf_below(),
            asr_low_conf_fuzzy_delta: default_low_conf_delta(),
            polish_enabled: false,
            polish_endpoint: default_polish_endpoint(),
            polish_model: default_polish_model(),
            polish_timeout_secs: default_polish_timeout(),
            polish_temperature: default_polish_temperature(),
            polish_mode: default_polish_mode(),
        }
    }
}

impl AppSettings {
    pub fn normalized(mut self) -> Self {
        self.polish_timeout_secs = self.polish_timeout_secs.clamp(1, 10);
        if !self.polish_temperature.is_finite() {
            self.polish_temperature = default_polish_temperature();
        }
        self.polish_temperature = self.polish_temperature.clamp(0.0, 1.5);
        if !(0.0..=1.0).contains(&self.asr_fuzzy_threshold) {
            self.asr_fuzzy_threshold = default_fuzzy_threshold();
        }
        if !(0.0..=1.0).contains(&self.asr_low_conf_below) {
            self.asr_low_conf_below = default_low_conf_below();
        }
        self.asr_low_conf_fuzzy_delta = self.asr_low_conf_fuzzy_delta.clamp(0.0, 0.5);
        if self.polish_mode != "entity_spelling" {
            self.polish_mode = "light_polish".into();
        }
        self.polish_endpoint = self
            .polish_endpoint
            .trim()
            .trim_end_matches('/')
            .to_string();
        if self.polish_endpoint.is_empty() {
            self.polish_endpoint = default_polish_endpoint();
        }
        if self.polish_model.trim().is_empty() {
            self.polish_model = default_polish_model();
        }
        self
    }
}

impl AppSettings {
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<AppSettings>(&s).ok())
            .unwrap_or_default()
            .normalized()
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

#[derive(Debug, Clone)]
pub struct CorrectionSurface {
    pub card_id: String,
    pub canonical: String,
    pub surface: String,
    pub description: String,
}

pub struct Database {
    conn: Connection,
    path: Option<PathBuf>,
    version: u32,
    encrypted: bool,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        if path.exists() && !is_plaintext_sqlite(path) {
            return Err(StorageError::Migration(
                "数据库文件已加密，需要钥匙串中的密钥才能打开".into(),
            ));
        }
        Self::open_plain(path)
    }

    fn open_plain(path: &Path) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| StorageError::Io(e.to_string()))?;
        }
        let conn = Connection::open(path).map_err(|e| StorageError::Db(e.to_string()))?;
        let mut db = Self {
            conn,
            path: Some(path.to_path_buf()),
            version: 0,
            encrypted: false,
        };
        db.migrate()?;
        Ok(db)
    }

    pub fn open_encrypted(path: &Path, key: &str) -> Result<Self, StorageError> {
        if is_plaintext_sqlite(path) {
            return Err(StorageError::Migration(
                "数据库仍是明文，不能用密钥打开".into(),
            ));
        }
        let conn = Connection::open(path).map_err(|e| StorageError::Db(e.to_string()))?;
        crypto::apply_key(&conn, key)?;
        let mut db = Self {
            conn,
            path: Some(path.to_path_buf()),
            version: 0,
            encrypted: true,
        };
        db.migrate()?;
        Ok(db)
    }

    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory().map_err(|e| StorageError::Db(e.to_string()))?;
        let mut db = Self {
            conn,
            path: None,
            version: 0,
            encrypted: false,
        };
        db.migrate()?;
        Ok(db)
    }

    pub fn is_encrypted(&self) -> bool {
        self.encrypted
    }

    pub fn is_persistent(&self) -> bool {
        self.path.is_some()
    }

    /// Turn SQLCipher on. Keychain failure leaves the plaintext file in place.
    pub fn enable_encryption(&mut self, keys: &dyn KeyStore) -> Result<(), StorageError> {
        if self.encrypted {
            return Ok(());
        }
        let path = self
            .path
            .clone()
            .ok_or_else(|| StorageError::Migration("内存数据库不能加密".into()))?;
        let key = crypto::random_key()?;
        keys.store_key(&key)?;
        self.close_file();
        match crypto::encrypt_database_file(&path, &key) {
            Ok(()) => match Self::open_encrypted(&path, &key) {
                Ok(opened) => {
                    *self = opened;
                    Ok(())
                }
                Err(err) => {
                    self.recover_after_migration(&path, Some(&key), keys);
                    Err(err)
                }
            },
            Err(err) => {
                self.recover_after_migration(&path, Some(&key), keys);
                Err(err)
            }
        }
    }

    /// Turn SQLCipher off and write a normal SQLite file again.
    pub fn disable_encryption(&mut self, keys: &dyn KeyStore) -> Result<(), StorageError> {
        if !self.encrypted {
            return Ok(());
        }
        let path = self
            .path
            .clone()
            .ok_or_else(|| StorageError::Migration("内存数据库不能解密".into()))?;
        let key = keys.load_key()?.ok_or_else(|| {
            StorageError::Keychain("找不到数据库密钥，无法解密，文件保持加密".into())
        })?;
        self.close_file();
        match crypto::decrypt_database_file(&path, &key) {
            Ok(()) => {
                let _ = keys.delete_key();
                *self = Self::open_plain(&path)?;
                Ok(())
            }
            Err(err) => {
                self.recover_after_migration(&path, Some(&key), keys);
                Err(err)
            }
        }
    }

    fn recover_after_migration(&mut self, path: &Path, key: Option<&str>, keys: &dyn KeyStore) {
        if is_plaintext_sqlite(path) {
            let _ = keys.delete_key();
            if let Ok(opened) = Self::open_plain(path) {
                *self = opened;
            }
            return;
        }
        if let Some(key) = key {
            if let Ok(opened) = Self::open_encrypted(path, key) {
                *self = opened;
            }
        }
    }

    fn close_file(&mut self) {
        if let Ok(conn) = Connection::open_in_memory() {
            self.conn = conn;
        }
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

    pub fn list_correction_surfaces(&self) -> Result<Vec<CorrectionSurface>, StorageError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, name, name, COALESCE(description, '')
                 FROM entity_card
                 WHERE COALESCE(deleted, 0) = 0
                 UNION ALL
                 SELECT c.id, c.name, a.surface, COALESCE(c.description, '')
                 FROM entity_alias a
                 JOIN entity_card c ON c.id = a.card_id
                 WHERE COALESCE(c.deleted, 0) = 0",
            )
            .map_err(|e| StorageError::Db(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(CorrectionSurface {
                    card_id: row.get(0)?,
                    canonical: row.get(1)?,
                    surface: row.get(2)?,
                    description: row.get(3)?,
                })
            })
            .map_err(|e| StorageError::Db(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| StorageError::Db(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn put_debug(&self, history_id: &str, payload: &str) -> Result<(), StorageError> {
        self.conn
            .execute(
                "INSERT INTO dictation_debug (history_id, payload) VALUES (?1, ?2)
                 ON CONFLICT(history_id) DO UPDATE SET payload = excluded.payload",
                params![history_id, payload],
            )
            .map_err(|e| StorageError::Db(e.to_string()))?;
        Ok(())
    }

    pub fn get_debug(&self, history_id: &str) -> Result<Option<String>, StorageError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM dictation_debug WHERE history_id = ?1")
            .map_err(|e| StorageError::Db(e.to_string()))?;
        let mut rows = stmt
            .query(params![history_id])
            .map_err(|e| StorageError::Db(e.to_string()))?;
        match rows.next().map_err(|e| StorageError::Db(e.to_string()))? {
            Some(row) => Ok(Some(
                row.get(0).map_err(|e| StorageError::Db(e.to_string()))?,
            )),
            None => Ok(None),
        }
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
        assert!(!loaded.encrypt_local_data);
        assert!(!loaded.asr_confidence_weighting);
        assert!(!loaded.polish_enabled);
        assert_eq!(loaded.polish_timeout_secs, 3);
        assert_eq!(loaded.polish_mode, "light_polish");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn legacy_settings_json_keeps_safe_defaults() {
        let path =
            std::env::temp_dir().join(format!("sv-settings-legacy-{}.json", std::process::id()));
        std::fs::write(
            &path,
            r#"{"hotkey":"F8","hold_to_talk":true,"model_id":"whisper-base","mic_device_id":null,"language":"zh"}"#,
        )
        .unwrap();
        let loaded = AppSettings::load(&path);
        assert_eq!(loaded.hotkey, "F8");
        assert!(!loaded.encrypt_local_data);
        assert!(!loaded.asr_confidence_weighting);
        assert!(!loaded.polish_enabled);
        assert_eq!(loaded.polish_endpoint, "http://127.0.0.1:11434/v1");
        let _ = std::fs::remove_file(&path);
    }

    fn temp_db() -> PathBuf {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::env::temp_dir().join(format!("sv-db-{}-{n}.db", std::process::id()))
    }

    fn sample(id: &str) -> HistoryRecord {
        HistoryRecord {
            id: id.into(),
            mode: "voice_transcript".into(),
            transcript: "hello".into(),
            refined_text: "hello".into(),
            duration_ms: 10,
            audio_path: None,
            model: None,
            created_at: 10,
        }
    }

    #[test]
    fn encryption_roundtrip_and_key_not_in_errors() {
        let path = temp_db();
        let _ = std::fs::remove_file(&path);
        let keys = MemoryKeyStore::default();
        let mut db = Database::open(&path).unwrap();
        db.insert_history(&sample("h1")).unwrap();
        db.enable_encryption(&keys).unwrap();
        assert!(db.is_encrypted());
        assert!(!is_plaintext_sqlite(&path));
        assert!(!backup_exists(&path));
        assert!(keys.load_key().unwrap().is_some());
        let key = keys.load_key().unwrap().unwrap();
        assert_eq!(key.len(), 64);
        assert!(key.chars().all(|c| c.is_ascii_hexdigit()));
        drop(db);

        let db = Database::open_encrypted(&path, &key).unwrap();
        assert_eq!(db.list_history(10).unwrap()[0].transcript, "hello");
        let opened = Database::open_encrypted(
            &path,
            "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff",
        );
        let err = match opened {
            Err(err) => err.to_string(),
            Ok(_) => panic!("wrong key must not open the database"),
        };
        assert!(!err.contains(&key));
        drop(db);

        let mut db = Database::open_encrypted(&path, &key).unwrap();
        db.disable_encryption(&keys).unwrap();
        assert!(!db.is_encrypted());
        assert!(is_plaintext_sqlite(&path));
        assert!(keys.load_key().unwrap().is_none());
        assert_eq!(db.list_history(10).unwrap().len(), 1);
        assert!(!backup_exists(&path));
        let _ = std::fs::remove_file(&path);
    }

    fn backup_exists(path: &std::path::Path) -> bool {
        let mut name = path.as_os_str().to_os_string();
        name.push(".bak");
        std::path::PathBuf::from(name).exists()
    }

    #[test]
    fn keychain_failure_keeps_plaintext() {
        struct Deny;
        impl KeyStore for Deny {
            fn load_key(&self) -> Result<Option<String>, StorageError> {
                Err(StorageError::Keychain("secret-service 不可用".into()))
            }
            fn store_key(&self, _key: &str) -> Result<(), StorageError> {
                Err(StorageError::Keychain(
                    "钥匙串不可用，数据库保持明文".into(),
                ))
            }
            fn delete_key(&self) -> Result<(), StorageError> {
                Ok(())
            }
        }
        let path = temp_db();
        let _ = std::fs::remove_file(&path);
        let mut db = Database::open(&path).unwrap();
        db.insert_history(&sample("h2")).unwrap();
        let err = db.enable_encryption(&Deny).unwrap_err();
        assert!(matches!(err, StorageError::Keychain(_)));
        assert!(!db.is_encrypted());
        assert!(is_plaintext_sqlite(&path));
        assert_eq!(db.list_history(5).unwrap().len(), 1);
        let _ = std::fs::remove_file(&path);
    }
}
