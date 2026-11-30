//! Local storage: SQLite history + JSON settings.
//!
//! SQLCipher (LOCAL_PLAN) is deferred; M0/M1 use bundled rusqlite.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const SCHEMA_VERSION: u32 = 3;

fn default_llm_base_url() -> String {
    "http://127.0.0.1:11434/v1".into()
}

fn default_llm_model() -> String {
    "qwen3:1.7b-q4_K_M".into()
}

fn default_asr_backend() -> String {
    "whisper_inproc".into()
}

fn default_llm_backend() -> String {
    "ollama".into()
}

fn default_fallback_policy() -> String {
    "ask".into()
}

fn default_fallback_model() -> String {
    "whisper-base".into()
}

fn default_pending_max() -> u32 {
    20
}

fn default_polish_timeout() -> u64 {
    3
}

fn default_polish_temperature() -> f32 {
    0.2
}

fn default_true() -> bool {
    true
}

fn default_stream_lookback() -> u32 {
    8_000
}

fn default_stream_revision_confirm() -> u32 {
    2
}

fn default_stream_hop() -> u32 {
    400
}

fn default_stream_window() -> u32 {
    1_200
}

fn default_stream_min_speech() -> u32 {
    280
}

fn default_vad_margin_db() -> f32 {
    9.0
}

fn default_stream_draft_model() -> String {
    "whisper-base".into()
}

fn default_kb_stream_phase() -> String {
    "auto".into()
}

fn default_polish_mode() -> String {
    "end_only".into()
}

fn default_local_omni_model() -> String {
    "qwen3-asr-0.6b-q4".into()
}

fn default_recording_sound() -> String {
    "off".into()
}

fn default_vad_engine() -> String {
    "auto".into()
}

fn default_vad_threshold() -> f32 {
    0.5
}

/// A remote OpenAI-compatible endpoint. The secret stays in the keychain.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredEndpoint {
    pub id: String,
    pub service: String,
    pub kind: String,
    pub name: String,
    pub base_url: String,
    pub auth: String,
    pub remote_model: String,
    pub primary: bool,
}

/// Logical bottom-center of the recording overlay, in CSS pixels.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OverlayPoint {
    pub x: f64,
    pub y: f64,
}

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
    /// Local polish. Off by default; dictation never calls the network unless this is true.
    #[serde(default)]
    pub llm_enabled: bool,
    /// OpenAI-compatible base URL. Ollama's default is `http://127.0.0.1:11434/v1`.
    #[serde(default = "default_llm_base_url")]
    pub llm_base_url: String,
    #[serde(default = "default_llm_model")]
    pub llm_model: String,
    /// `whisper_inproc` (default), `lan_server`, or `cloud_openai`.
    #[serde(default = "default_asr_backend")]
    pub asr_backend: String,
    #[serde(default)]
    pub asr_endpoint: String,
    #[serde(default)]
    pub asr_remote_model: String,
    /// `ask` (default) / `always` / `never`.
    #[serde(default = "default_fallback_policy")]
    pub fallback_policy: String,
    #[serde(default = "default_fallback_model")]
    pub fallback_model: String,
    #[serde(default = "default_pending_max")]
    pub pending_max_items: u32,
    /// Cloud ASR stays blocked until the user turns this on.
    #[serde(default)]
    pub allow_cloud_audio_upload: bool,
    #[serde(default = "default_llm_backend")]
    pub llm_backend: String,
    /// Polish request timeout. Default 3s, same as the previous hardcoded client.
    #[serde(default = "default_polish_timeout")]
    pub polish_timeout_secs: u64,
    /// Polish temperature. Default 0.2, same as the previous hardcoded body.
    #[serde(default = "default_polish_temperature")]
    pub polish_temperature: f32,
    /// Inbound only. Never written to settings.json.
    #[serde(default, skip_serializing)]
    pub asr_api_key: Option<String>,
    #[serde(default, skip_serializing)]
    pub llm_api_key: Option<String>,
    /// True when the keychain has a secret. Not a secret itself.
    #[serde(default)]
    pub asr_has_key: bool,
    #[serde(default)]
    pub llm_has_key: bool,
    /// Recording HUD. On by default; the window stays hidden until a session starts.
    #[serde(default = "default_true")]
    pub overlay_enabled: bool,
    /// When false, idle hides the HUD. When true, idle shrinks to a dot.
    #[serde(default)]
    pub overlay_show_idle: bool,
    /// When true, the capsule ignores drag.
    #[serde(default)]
    pub overlay_locked: bool,
    /// Per-display logical bottom-center. Key is the monitor name, or a bounds fallback.
    #[serde(default)]
    pub overlay_positions: BTreeMap<String, OverlayPoint>,
    /// Local ASR service switch. On unless the user turns it off.
    #[serde(default = "default_true")]
    pub asr_enabled: bool,
    /// TTS is not wired up. The switch is stored so the page can remember it.
    #[serde(default)]
    pub tts_enabled: bool,
    #[serde(default = "default_true")]
    pub asr_warmup: bool,
    #[serde(default)]
    pub llm_warmup: bool,
    #[serde(default)]
    pub endpoints: Vec<StoredEndpoint>,
    /// Master switch. On by default; off matches the current release-to-batch path.
    #[serde(default = "default_true")]
    pub streaming_asr: bool,
    /// Partial text in the overlay. The overlay itself lands in a later milestone.
    #[serde(default = "default_true")]
    pub show_partial_in_overlay: bool,
    /// When off, tentative text may only grow.
    #[serde(default = "default_true")]
    pub stream_revision_enabled: bool,
    #[serde(default = "default_stream_lookback")]
    pub stream_lookback_ms: u32,
    #[serde(default = "default_stream_revision_confirm")]
    pub stream_revision_confirm: u32,
    #[serde(default = "default_stream_hop")]
    pub stream_hop_ms: u32,
    #[serde(default = "default_stream_window")]
    pub stream_window_ms: u32,
    #[serde(default = "default_stream_min_speech")]
    pub stream_min_speech_ms: u32,
    #[serde(default = "default_vad_margin_db")]
    pub vad_margin_db: f32,
    /// Draft model for whisper rolling. The catalog downloads it into `models/<dir>/`.
    #[serde(default = "default_stream_draft_model")]
    pub stream_draft_model: String,
    /// `auto` / `always` / `never`. Phase A itself is a later milestone.
    #[serde(default = "default_kb_stream_phase")]
    pub kb_stream_phase_a: String,
    /// Overlay-only. Does not change the final paste.
    #[serde(default)]
    pub kb_stream_rewrite_high_only: bool,
    /// `end_only` (current polish), `debounce` (stored, not run yet), or `off`.
    #[serde(default = "default_polish_mode")]
    pub polish_mode: String,
    /// Per-model whisper device. `auto` / `cpu` / `gpu`. Missing keys follow the catalog.
    #[serde(default)]
    pub model_devices: BTreeMap<String, String>,
    /// Local sglang-omni process. Off until the user turns it on or starts a model.
    #[serde(default)]
    pub local_omni_enabled: bool,
    /// Catalog id of the local sglang-omni ASR model. The folder name stays on disk.
    #[serde(default = "default_local_omni_model")]
    pub local_omni_model: String,
    /// Unload idle local sglang-omni after N seconds (0 = disabled).
    #[serde(default)]
    pub omni_idle_unload_secs: u64,
    #[serde(default = "default_true")]
    pub auto_punctuation: bool,
    /// Automatically mute system audio output while recording and restore after.
    #[serde(default)]
    pub mute_output_while_recording: bool,
    /// Recording feedback chime: `off` / `soft` / `kalimba` / `wood`.
    #[serde(default = "default_recording_sound")]
    pub recording_sound: String,
    /// VAD engine: `auto` (in-process Silero ONNX with EnergyGate fallback), `silero`, or `energy`.
    #[serde(default = "default_vad_engine")]
    pub vad_engine: String,
    /// Silero VAD speech probability threshold (`0.1..=0.95`).
    #[serde(default = "default_vad_threshold")]
    pub vad_threshold: f32,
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
            llm_enabled: false,
            llm_base_url: default_llm_base_url(),
            llm_model: default_llm_model(),
            asr_backend: default_asr_backend(),
            asr_endpoint: String::new(),
            asr_remote_model: String::new(),
            fallback_policy: default_fallback_policy(),
            fallback_model: default_fallback_model(),
            pending_max_items: default_pending_max(),
            allow_cloud_audio_upload: false,
            llm_backend: default_llm_backend(),
            polish_timeout_secs: default_polish_timeout(),
            polish_temperature: default_polish_temperature(),
            asr_api_key: None,
            llm_api_key: None,
            asr_has_key: false,
            llm_has_key: false,
            overlay_enabled: true,
            overlay_show_idle: false,
            overlay_locked: false,
            overlay_positions: BTreeMap::new(),
            asr_enabled: true,
            tts_enabled: false,
            asr_warmup: true,
            llm_warmup: false,
            endpoints: Vec::new(),
            streaming_asr: true,
            show_partial_in_overlay: true,
            stream_revision_enabled: true,
            stream_lookback_ms: default_stream_lookback(),
            stream_revision_confirm: default_stream_revision_confirm(),
            stream_hop_ms: default_stream_hop(),
            stream_window_ms: default_stream_window(),
            stream_min_speech_ms: default_stream_min_speech(),
            vad_margin_db: default_vad_margin_db(),
            stream_draft_model: default_stream_draft_model(),
            kb_stream_phase_a: default_kb_stream_phase(),
            kb_stream_rewrite_high_only: false,
            polish_mode: default_polish_mode(),
            model_devices: BTreeMap::new(),
            local_omni_enabled: false,
            local_omni_model: default_local_omni_model(),
            omni_idle_unload_secs: 0,
            auto_punctuation: true,
            mute_output_while_recording: false,
            recording_sound: default_recording_sound(),
            vad_engine: default_vad_engine(),
            vad_threshold: default_vad_threshold(),
        }
    }
}

impl AppSettings {
    pub fn load(path: &Path) -> Self {
        let mut settings: Self = fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        settings.migrate_catalog_models();
        settings
    }

    /// Upgrade only product-owned model selections. Remote endpoint model names are opaque.
    pub fn migrate_catalog_models(&mut self) {
        for id in [&mut self.local_omni_model, &mut self.model_id] {
            if matches!(id.as_str(), "qwen3-asr-0.6b" | "qwen3-asr-1.7b") {
                id.push_str("-q4");
            }
        }
        if self.llm_backend == "ollama" {
            self.llm_model = match self.llm_model.as_str() {
                "qwen2.5:3b" | "qwen2.5-3b" | "qwen3-1.7b" | "qwen3:1.7b" => default_llm_model(),
                "qwen3-0.6b" | "qwen3:0.6b" => "qwen3:0.6b-q4_K_M".into(),
                "qwen3-4b" | "qwen3:4b" => "qwen3:4b-q4_K_M".into(),
                "qwen3-8b" | "qwen3:8b" => "qwen3:8b-q4_K_M".into(),
                _ => return,
            };
        }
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
        let current = read_schema_version(&self.conn);
        if current < 1 {
            self.conn
                .execute_batch(Self::schema_sql())
                .map_err(|e| StorageError::Migration(e.to_string()))?;
        }
        if current < 2 {
            self.conn
                .execute_batch(Self::schema_v2_sql())
                .map_err(|e| StorageError::Migration(e.to_string()))?;
        }
        if current < 3 {
            self.conn
                .execute_batch(Self::schema_v3_sql())
                .map_err(|e| StorageError::Migration(e.to_string()))?;
        }
        self.conn
            .execute(
                "INSERT OR REPLACE INTO meta(key, value) VALUES ('schema_version', ?1)",
                params![SCHEMA_VERSION.to_string()],
            )
            .map_err(|e| StorageError::Migration(e.to_string()))?;
        self.version = SCHEMA_VERSION;
        Ok(())
    }

    /// Borrow the connection so `smartvoice-kb` can run card SQL without a crate cycle.
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    pub fn schema_version(&self) -> u32 {
        self.version
    }

    pub fn schema_sql() -> &'static str {
        include_str!("../schema/0001_init.sql")
    }

    pub fn schema_v2_sql() -> &'static str {
        include_str!("../schema/0002_m2.sql")
    }

    pub fn schema_v3_sql() -> &'static str {
        include_str!("../schema/0003_card_name_key.sql")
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

    /// Insert a history record only when its `id` does not already exist.
    /// Returns `true` if inserted, `false` if skipped.
    pub fn insert_history_if_absent(&self, rec: &HistoryRecord) -> Result<bool, StorageError> {
        let changed = self
            .conn
            .execute(
                "INSERT OR IGNORE INTO history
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
        Ok(changed > 0)
    }

    pub fn clear_history(&self) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM history", [])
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

    pub fn get_history(&self, id: &str) -> Result<Option<HistoryRecord>, StorageError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, mode, transcript, refined_text, duration_ms, audio_path, model, created_at
                 FROM history WHERE id = ?1",
            )
            .map_err(|e| StorageError::Db(e.to_string()))?;
        let mut rows = stmt
            .query(params![id])
            .map_err(|e| StorageError::Db(e.to_string()))?;
        if let Some(row) = rows.next().map_err(|e| StorageError::Db(e.to_string()))? {
            Ok(Some(HistoryRecord {
                id: row.get(0).map_err(|e| StorageError::Db(e.to_string()))?,
                mode: row.get(1).map_err(|e| StorageError::Db(e.to_string()))?,
                transcript: row.get(2).map_err(|e| StorageError::Db(e.to_string()))?,
                refined_text: row.get(3).map_err(|e| StorageError::Db(e.to_string()))?,
                duration_ms: row
                    .get::<_, i64>(4)
                    .map_err(|e| StorageError::Db(e.to_string()))?
                    as u64,
                audio_path: row.get(5).map_err(|e| StorageError::Db(e.to_string()))?,
                model: row.get(6).map_err(|e| StorageError::Db(e.to_string()))?,
                created_at: row.get(7).map_err(|e| StorageError::Db(e.to_string()))?,
            }))
        } else {
            Ok(None)
        }
    }

    pub fn update_history_body(
        &self,
        id: &str,
        transcript: &str,
        refined: &str,
        model: &str,
    ) -> Result<bool, StorageError> {
        let changed = self
            .conn
            .execute(
                "UPDATE history SET transcript = ?1, refined_text = ?2, model = ?3 WHERE id = ?4",
                params![transcript, refined, model, id],
            )
            .map_err(|e| StorageError::Db(e.to_string()))?;
        Ok(changed > 0)
    }

    pub fn update_refined_text(&self, id: &str, refined: &str) -> Result<bool, StorageError> {
        let n = self
            .conn
            .execute(
                "UPDATE history SET refined_text = ?1 WHERE id = ?2",
                params![refined, id],
            )
            .map_err(|e| StorageError::Db(e.to_string()))?;
        Ok(n > 0)
    }

    pub fn insert_edit(
        &self,
        history_id: &str,
        original: &str,
        edited: &str,
        created_at: i64,
    ) -> Result<(), StorageError> {
        self.conn
            .execute(
                "INSERT INTO edits (history_id, original, edited, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![history_id, original, edited, created_at],
            )
            .map_err(|e| StorageError::Db(e.to_string()))?;
        Ok(())
    }
}

fn read_schema_version(conn: &Connection) -> u32 {
    let exists: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meta'",
            [],
            |_| Ok(true),
        )
        .unwrap_or(false);
    if !exists {
        return 0;
    }
    conn.query_row(
        "SELECT value FROM meta WHERE key = 'schema_version'",
        [],
        |row| row.get::<_, String>(0),
    )
    .ok()
    .and_then(|s| s.parse().ok())
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retired_local_models_migrate_without_rewriting_remote_names() {
        let mut settings = AppSettings {
            local_omni_model: "qwen3-asr-1.7b".into(),
            model_id: "qwen3-asr-0.6b".into(),
            llm_model: "qwen2.5:3b".into(),
            ..AppSettings::default()
        };
        settings.migrate_catalog_models();
        assert_eq!(settings.local_omni_model, "qwen3-asr-1.7b-q4");
        assert_eq!(settings.model_id, "qwen3-asr-0.6b-q4");
        assert_eq!(settings.llm_model, "qwen3:1.7b-q4_K_M");
        for size in ["0.6b", "1.7b", "4b", "8b"] {
            settings.llm_model = format!("qwen3:{size}");
            settings.migrate_catalog_models();
            assert_eq!(settings.llm_model, format!("qwen3:{size}-q4_K_M"));
        }
        settings.llm_backend = "lan_server".into();
        settings.llm_model = "qwen2.5:3b".into();
        settings.migrate_catalog_models();
        assert_eq!(settings.llm_model, "qwen2.5:3b");
    }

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
        let mut overlay_positions = BTreeMap::new();
        overlay_positions.insert("Built-in".into(), OverlayPoint { x: 640.0, y: 800.0 });
        let s = AppSettings {
            hotkey: "F8".into(),
            model_id: "whisper-tiny".into(),
            models_dir: Some("/tmp/sv-models".into()),
            overlay_show_idle: true,
            overlay_positions,
            ..AppSettings::default()
        };
        s.save(&path).unwrap();
        let loaded = AppSettings::load(&path);
        assert_eq!(loaded.hotkey, "F8");
        assert_eq!(loaded.model_id, "whisper-tiny");
        assert_eq!(loaded.language.as_deref(), Some("zh"));
        assert_eq!(loaded.models_dir.as_deref(), Some("/tmp/sv-models"));
        assert!(loaded.overlay_enabled);
        assert!(loaded.overlay_show_idle);
        assert!(!loaded.overlay_locked);
        assert_eq!(
            loaded.overlay_positions.get("Built-in"),
            Some(&OverlayPoint { x: 640.0, y: 800.0 })
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn old_settings_json_defaults_llm_off() {
        let path =
            std::env::temp_dir().join(format!("sv-settings-old-{}.json", std::process::id()));
        std::fs::write(
            &path,
            r#"{"hotkey":"F8","hold_to_talk":true,"model_id":"whisper-tiny","mic_device_id":null,"language":"zh","models_dir":null}"#,
        )
        .unwrap();
        let loaded = AppSettings::load(&path);
        assert!(!loaded.llm_enabled);
        assert_eq!(loaded.llm_base_url, "http://127.0.0.1:11434/v1");
        assert_eq!(loaded.llm_model, "qwen3:1.7b-q4_K_M");
        assert!(!loaded.llm_enabled);
        assert_eq!(loaded.asr_backend, "whisper_inproc");
        assert_eq!(loaded.fallback_policy, "ask");
        assert!(!loaded.allow_cloud_audio_upload);
        assert_eq!(loaded.pending_max_items, 20);
        assert_eq!(loaded.polish_timeout_secs, 3);
        assert_eq!(loaded.polish_temperature, 0.2);
        assert!(loaded.asr_api_key.is_none());
        assert_eq!(loaded.hotkey, "F8");
        assert!(loaded.overlay_enabled);
        assert!(!loaded.overlay_show_idle);
        assert!(!loaded.overlay_locked);
        assert!(loaded.overlay_positions.is_empty());
        assert!(loaded.asr_enabled);
        assert!(!loaded.tts_enabled);
        assert!(loaded.asr_warmup);
        assert!(!loaded.llm_warmup);
        assert!(loaded.endpoints.is_empty());
        assert!(loaded.streaming_asr);
        assert!(loaded.show_partial_in_overlay);
        assert!(loaded.stream_revision_enabled);
        assert_eq!(loaded.stream_lookback_ms, 8_000);
        assert_eq!(loaded.stream_revision_confirm, 2);
        assert_eq!(loaded.stream_hop_ms, 400);
        assert_eq!(loaded.stream_window_ms, 1_200);
        assert_eq!(loaded.stream_min_speech_ms, 280);
        assert_eq!(loaded.vad_margin_db, 9.0);
        assert_eq!(loaded.stream_draft_model, "whisper-base");
        assert_eq!(loaded.kb_stream_phase_a, "auto");
        assert!(!loaded.kb_stream_rewrite_high_only);
        assert_eq!(loaded.polish_mode, "end_only");
        assert!(loaded.model_devices.is_empty());
        assert!(!loaded.local_omni_enabled);
        assert_eq!(loaded.local_omni_model, "qwen3-asr-0.6b-q4");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn streaming_switches_can_all_be_turned_off() {
        let path =
            std::env::temp_dir().join(format!("sv-settings-stream-{}.json", std::process::id()));
        let settings = AppSettings {
            streaming_asr: false,
            show_partial_in_overlay: false,
            stream_revision_enabled: false,
            stream_lookback_ms: 1_000,
            stream_revision_confirm: 1,
            stream_hop_ms: 200,
            stream_window_ms: 800,
            stream_min_speech_ms: 0,
            vad_margin_db: 0.0,
            stream_draft_model: "whisper-tiny".into(),
            kb_stream_phase_a: "never".into(),
            kb_stream_rewrite_high_only: true,
            polish_mode: "off".into(),
            local_omni_enabled: false,
            ..AppSettings::default()
        };
        settings.save(&path).unwrap();
        let loaded = AppSettings::load(&path);
        assert!(!loaded.streaming_asr);
        assert!(!loaded.show_partial_in_overlay);
        assert!(!loaded.stream_revision_enabled);
        assert_eq!(loaded.stream_lookback_ms, 1_000);
        assert_eq!(loaded.stream_revision_confirm, 1);
        assert_eq!(loaded.stream_hop_ms, 200);
        assert_eq!(loaded.stream_window_ms, 800);
        assert_eq!(loaded.stream_min_speech_ms, 0);
        assert_eq!(loaded.vad_margin_db, 0.0);
        assert_eq!(loaded.stream_draft_model, "whisper-tiny");
        assert_eq!(loaded.kb_stream_phase_a, "never");
        assert!(loaded.kb_stream_rewrite_high_only);
        assert_eq!(loaded.polish_mode, "off");
        assert!(!loaded.local_omni_enabled);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn settings_json_never_contains_an_api_key() {
        let path =
            std::env::temp_dir().join(format!("sv-settings-secret-{}.json", std::process::id()));
        let settings = AppSettings {
            asr_api_key: Some("super-secret-token".into()),
            llm_api_key: Some("llm-secret-token".into()),
            asr_has_key: true,
            ..AppSettings::default()
        };
        settings.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("super-secret-token"));
        assert!(!text.contains("llm-secret-token"));
        assert!(!text.contains("asr_api_key"));
        assert!(text.contains("asr_has_key"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn upgrades_v1_schema() {
        let path = std::env::temp_dir().join(format!(
            "sv-db-upgrade-{}-{}.db",
            std::process::id(),
            SCHEMA_VERSION
        ));
        let _ = std::fs::remove_file(&path);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(Database::schema_sql()).unwrap();
            conn.execute(
                "INSERT INTO meta(key, value) VALUES ('schema_version', '1')",
                [],
            )
            .unwrap();
        }
        let db = Database::open(&path).unwrap();
        assert_eq!(db.schema_version(), 3);
        let cols: Vec<String> = {
            let mut stmt = db
                .conn()
                .prepare("PRAGMA table_info(retrieval_log)")
                .unwrap();
            let rows = stmt.query_map([], |row| row.get::<_, String>(1)).unwrap();
            rows.map(|r| r.unwrap()).collect()
        };
        assert!(cols.iter().any(|c| c == "tier"));
        assert!(cols.iter().any(|c| c == "action"));
        assert!(cols.iter().any(|c| c == "surface"));
        let card_cols: Vec<String> = {
            let mut stmt = db.conn().prepare("PRAGMA table_info(entity_card)").unwrap();
            let rows = stmt.query_map([], |row| row.get::<_, String>(1)).unwrap();
            rows.map(|r| r.unwrap()).collect()
        };
        assert!(card_cols.iter().any(|c| c == "project_tags"));
        assert!(card_cols.iter().any(|c| c == "hits"));
        assert!(card_cols.iter().any(|c| c == "rejects"));
        assert!(card_cols.iter().any(|c| c == "name_key"));
        let _ = std::fs::remove_file(&path);
    }
}
