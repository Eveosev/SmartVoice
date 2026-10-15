-- M2: normalized card name. Unique among live cards.
-- The partial unique index is created after Rust dedupe (see KbStore::open),
-- so existing duplicate rows can be merged before the constraint is enforced.

ALTER TABLE entity_card ADD COLUMN name_key TEXT;
