-- M2: retrieval log columns, card stats, alias surface index.
-- Applied once when schema_version < 2. Fresh databases run 0001 then this file.

ALTER TABLE retrieval_log ADD COLUMN tier TEXT;
ALTER TABLE retrieval_log ADD COLUMN action TEXT;
ALTER TABLE retrieval_log ADD COLUMN surface TEXT;
ALTER TABLE retrieval_log ADD COLUMN start_off INTEGER;
ALTER TABLE retrieval_log ADD COLUMN end_off INTEGER;

ALTER TABLE entity_card ADD COLUMN project_tags TEXT;
ALTER TABLE entity_card ADD COLUMN hits INTEGER DEFAULT 0;
ALTER TABLE entity_card ADD COLUMN rejects INTEGER DEFAULT 0;

CREATE INDEX IF NOT EXISTS idx_rlog_history ON retrieval_log(history_id);
CREATE INDEX IF NOT EXISTS idx_alias_surface ON entity_alias(surface);
