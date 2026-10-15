-- SmartVoice schema. Plain SQLite until the user turns on SQLCipher.
-- See docs/KB_DESIGN.md appendix C.

CREATE TABLE IF NOT EXISTS meta (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS history (
  id TEXT PRIMARY KEY,
  mode TEXT NOT NULL DEFAULT 'voice_transcript',
  transcript TEXT NOT NULL,
  refined_text TEXT NOT NULL,
  duration_ms INTEGER,
  audio_path TEXT,
  model TEXT,
  created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_history_created ON history(created_at DESC);

CREATE TABLE IF NOT EXISTS recordings (
  id TEXT PRIMARY KEY,
  path TEXT NOT NULL,
  duration_ms INTEGER,
  created_at INTEGER NOT NULL,
  expires_at INTEGER
);

CREATE TABLE IF NOT EXISTS transcripts (
  id TEXT PRIMARY KEY,
  recording_id TEXT,
  text TEXT NOT NULL,
  detected_language TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS refinements (
  id TEXT PRIMARY KEY,
  transcript_id TEXT,
  mode TEXT NOT NULL,
  refined_text TEXT NOT NULL,
  model TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS context_snapshots (
  id TEXT PRIMARY KEY,
  history_id TEXT,
  app_name TEXT,
  window_title TEXT,
  selected_text TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS edits (
  id INTEGER PRIMARY KEY,
  history_id TEXT,
  original TEXT,
  edited TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS dictionary (
  id TEXT PRIMARY KEY,
  surface TEXT NOT NULL,
  replacement TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS usage_events (
  id INTEGER PRIMARY KEY,
  kind TEXT NOT NULL,
  payload TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS entity_card (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  description TEXT,
  lang TEXT,
  links TEXT,
  privacy_scope TEXT DEFAULT 'global',
  created_at INTEGER,
  updated_at INTEGER,
  deleted INTEGER DEFAULT 0
);

CREATE TABLE IF NOT EXISTS entity_alias (
  card_id TEXT REFERENCES entity_card(id),
  surface TEXT NOT NULL,
  kind TEXT NOT NULL,
  pinyin_key TEXT,
  source TEXT,
  hits INTEGER DEFAULT 0,
  PRIMARY KEY (card_id, surface)
);

CREATE INDEX IF NOT EXISTS idx_alias_pinyin ON entity_alias(pinyin_key);

CREATE TABLE IF NOT EXISTS project (
  id TEXT PRIMARY KEY,
  name TEXT,
  match_rules TEXT
);

CREATE TABLE IF NOT EXISTS card_project (
  card_id TEXT,
  project_id TEXT,
  PRIMARY KEY (card_id, project_id)
);

CREATE TABLE IF NOT EXISTS card_embedding (
  card_id TEXT PRIMARY KEY,
  model TEXT,
  vec BLOB
);

CREATE TABLE IF NOT EXISTS correction_event (
  id INTEGER PRIMARY KEY,
  history_id TEXT,
  wrong TEXT,
  right TEXT,
  card_id TEXT,
  app TEXT,
  project_id TEXT,
  created_at INTEGER,
  status TEXT
);

CREATE TABLE IF NOT EXISTS retrieval_log (
  history_id TEXT,
  phase INTEGER,
  card_id TEXT,
  score REAL,
  kept INTEGER,
  created_at INTEGER
);

CREATE TABLE IF NOT EXISTS kb_document (
  id TEXT PRIMARY KEY,
  title TEXT,
  path TEXT,
  project_id TEXT,
  updated_at INTEGER
);

CREATE TABLE IF NOT EXISTS kb_chunk (
  id INTEGER PRIMARY KEY,
  doc_id TEXT,
  text TEXT,
  vec BLOB
);

-- Per-history retrieval / polish debug. Absent when a row predates the panel.
CREATE TABLE IF NOT EXISTS dictation_debug (
  history_id TEXT PRIMARY KEY,
  payload TEXT NOT NULL
);
