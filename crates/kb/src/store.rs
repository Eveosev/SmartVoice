//! Entity-card CRUD, CSV, and in-memory index kept in sync with SQLite.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rusqlite::{params, OptionalExtension};
use serde_json::Value;
use smartvoice_storage::Database;
use uuid::Uuid;

use crate::card::{
    clip_description, CardQuery, EntityAlias, EntityCard, ImportReport, PrivacyScope, CSV_HEADER,
};
use crate::learn::{diff_pairs, CorrectionEvent, LEARN_THRESHOLD};
use crate::matcher::{CardStats, MatcherIndex};
use crate::pinyin_key;
use crate::retrieval::RetrievalLogEntry;
use crate::KbError;

struct Mem {
    index: Arc<MatcherIndex>,
    cards: Vec<EntityCard>,
    stats: HashMap<String, CardStats>,
}

pub struct KbStore {
    db: Database,
    mem: Mutex<Mem>,
}

impl KbStore {
    pub fn open(db: Database) -> Result<Self, KbError> {
        let store = Self {
            db,
            mem: Mutex::new(Mem {
                index: Arc::new(MatcherIndex::build(&[])),
                cards: Vec::new(),
                stats: HashMap::new(),
            }),
        };
        store.reload()?;
        Ok(store)
    }

    pub fn db(&self) -> &Database {
        &self.db
    }

    pub fn list_cards(&self, q: CardQuery) -> Result<Vec<EntityCard>, KbError> {
        let mem = self.lock()?;
        let needle = q.search.as_deref().map(|s| s.to_lowercase());
        let mut out: Vec<EntityCard> = mem
            .cards
            .iter()
            .filter(|c| {
                if let Some(pid) = q.project_id.as_deref() {
                    if !c.project_tags.iter().any(|t| t == pid) {
                        return false;
                    }
                }
                if let Some(n) = &needle {
                    let name_hit = c.name.to_lowercase().contains(n);
                    let alias_hit = c
                        .aliases
                        .iter()
                        .any(|a| a.surface.to_lowercase().contains(n));
                    if !name_hit && !alias_hit {
                        return false;
                    }
                }
                true
            })
            .take(q.limit.max(1) as usize)
            .cloned()
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    pub fn get_card(&self, id: &str) -> Result<EntityCard, KbError> {
        self.lock()?
            .cards
            .iter()
            .find(|c| c.id == id)
            .cloned()
            .ok_or_else(|| KbError::NotFound(id.to_string()))
    }

    pub fn upsert_card(&self, mut card: EntityCard) -> Result<EntityCard, KbError> {
        card.name = card.name.trim().to_string();
        if card.name.is_empty() {
            return Err(KbError::Invalid("name is empty".into()));
        }
        card.description = clip_description(&card.description);
        if card.id.trim().is_empty() {
            card.id = Uuid::new_v4().to_string();
        }
        let now = now_secs();
        if card.created_at == 0 {
            card.created_at = now;
        }
        card.updated_at = now;
        for alias in &mut card.aliases {
            alias.surface = alias.surface.trim().to_string();
            if alias.kind != "misrecognition" {
                alias.kind = "alias".into();
            }
            if alias.source.is_empty() {
                alias.source = "manual".into();
            }
            if alias.pinyin_key.as_deref().unwrap_or("").is_empty() {
                let key = pinyin_key(&alias.surface);
                alias.pinyin_key = if key.is_empty() { None } else { Some(key) };
            }
        }
        card.aliases
            .retain(|a| !a.surface.is_empty() && a.surface != card.name);
        self.write_card(&card, false)?;
        self.reload()?;
        self.get_card(&card.id)
    }

    pub fn delete_card(&self, id: &str) -> Result<(), KbError> {
        let n = self
            .db
            .conn()
            .execute(
                "UPDATE entity_card SET deleted = 1, updated_at = ?1 WHERE id = ?2 AND deleted = 0",
                params![now_secs(), id],
            )
            .map_err(|e| KbError::Storage(e.to_string()))?;
        if n == 0 {
            return Err(KbError::NotFound(id.to_string()));
        }
        self.reload()?;
        Ok(())
    }

    pub fn import_csv(&self, csv: &str) -> Result<ImportReport, KbError> {
        let mut report = ImportReport::default();
        let mut reader = csv::ReaderBuilder::new()
            .flexible(true)
            .trim(csv::Trim::All)
            .from_reader(csv.as_bytes());
        let headers = reader
            .headers()
            .map_err(|e| KbError::Csv(e.to_string()))?
            .iter()
            .map(|h| h.to_string())
            .collect::<Vec<_>>();
        if headers.first().map(String::as_str) != Some("name") {
            return Err(KbError::Csv(
                "expected header name,aliases,misrecognitions,description,project_tags,lang,privacy_scope"
                    .into(),
            ));
        }
        for (i, rec) in reader.records().enumerate() {
            let rec = match rec {
                Ok(r) => r,
                Err(e) => {
                    report.errors.push(format!("row {}: {e}", i + 2));
                    report.skipped += 1;
                    continue;
                }
            };
            let name = rec.get(0).unwrap_or("").trim();
            if name.is_empty() {
                report.skipped += 1;
                report.errors.push(format!("row {}: empty name", i + 2));
                continue;
            }
            let existing = self.find_by_name(name);
            let mut card = existing
                .clone()
                .unwrap_or_else(|| EntityCard::new("", name));
            let was_new = existing.is_none();
            card.name = name.to_string();
            let aliases = split_pipe(rec.get(1).unwrap_or(""));
            let mis = split_pipe(rec.get(2).unwrap_or(""));
            card.description = clip_description(rec.get(3).unwrap_or(""));
            card.project_tags = split_pipe(rec.get(4).unwrap_or(""));
            let lang = rec.get(5).unwrap_or("").trim();
            card.lang = if lang.is_empty() {
                None
            } else {
                Some(lang.to_string())
            };
            card.privacy_scope = PrivacyScope::parse(rec.get(6).unwrap_or("global"));
            card.aliases = aliases
                .into_iter()
                .map(|s| EntityAlias::new(s, "alias", "import"))
                .chain(
                    mis.into_iter()
                        .map(|s| EntityAlias::new(s, "misrecognition", "import")),
                )
                .collect();
            match self.upsert_card(card) {
                Ok(_) => {
                    if was_new {
                        report.inserted += 1;
                    } else {
                        report.updated += 1;
                    }
                }
                Err(e) => {
                    report.skipped += 1;
                    report.errors.push(format!("row {}: {e}", i + 2));
                }
            }
        }
        Ok(report)
    }

    pub fn export_csv(&self) -> Result<String, KbError> {
        let cards = self.list_cards(CardQuery::all())?;
        let mut wtr = csv::Writer::from_writer(Vec::new());
        wtr.write_record(CSV_HEADER)
            .map_err(|e| KbError::Csv(e.to_string()))?;
        for card in cards {
            let aliases = card
                .aliases
                .iter()
                .filter(|a| a.kind == "alias")
                .map(|a| a.surface.as_str())
                .collect::<Vec<_>>()
                .join("|");
            let mis = card
                .aliases
                .iter()
                .filter(|a| a.kind == "misrecognition")
                .map(|a| a.surface.as_str())
                .collect::<Vec<_>>()
                .join("|");
            wtr.write_record([
                card.name.as_str(),
                aliases.as_str(),
                mis.as_str(),
                card.description.as_str(),
                card.project_tags.join("|").as_str(),
                card.lang.as_deref().unwrap_or(""),
                card.privacy_scope.as_str(),
            ])
            .map_err(|e| KbError::Csv(e.to_string()))?;
        }
        let bytes = wtr.into_inner().map_err(|e| KbError::Csv(e.to_string()))?;
        String::from_utf8(bytes).map_err(|e| KbError::Csv(e.to_string()))
    }

    pub fn rebuild_index(&self) -> Result<Arc<MatcherIndex>, KbError> {
        self.reload()?;
        Ok(self.index())
    }

    pub fn index(&self) -> Arc<MatcherIndex> {
        self.mem
            .lock()
            .map(|m| Arc::clone(&m.index))
            .unwrap_or_else(|p| Arc::clone(&p.into_inner().index))
    }

    pub fn select_hotwords(
        &self,
        ctx: &crate::snapshot::ContextSnapshot,
    ) -> Result<crate::retrieval::HotwordSet, KbError> {
        Ok(self.pipeline()?.select_hotwords(ctx))
    }

    pub fn retrieve(
        &self,
        transcript: &crate::retrieval::Transcript,
        ctx: &crate::snapshot::ContextSnapshot,
    ) -> Result<crate::retrieval::RetrievalOutcome, KbError> {
        Ok(self.pipeline()?.retrieve(transcript, ctx))
    }

    fn pipeline(&self) -> Result<crate::retrieval::RetrievalPipeline, KbError> {
        let mem = self.lock()?;
        let matcher = crate::matcher::Matcher::from_parts(
            Arc::clone(&mem.index),
            mem.cards.clone(),
            mem.stats.clone(),
        );
        Ok(crate::retrieval::RetrievalPipeline::new(matcher))
    }

    pub fn cards_and_stats(
        &self,
    ) -> Result<(Vec<EntityCard>, HashMap<String, CardStats>), KbError> {
        let mem = self.lock()?;
        Ok((mem.cards.clone(), mem.stats.clone()))
    }

    pub fn record_applied(&self, card_ids: &[String]) -> Result<(), KbError> {
        let mut seen = Vec::new();
        for id in card_ids {
            if seen.contains(id) {
                continue;
            }
            seen.push(id.clone());
            self.db
                .conn()
                .execute(
                    "UPDATE entity_card SET hits = COALESCE(hits, 0) + 1 WHERE id = ?1",
                    params![id],
                )
                .map_err(|e| KbError::Storage(e.to_string()))?;
        }
        self.reload()?;
        Ok(())
    }

    pub fn record_reject(&self, history_id: &str, card_id: &str) -> Result<(), KbError> {
        let _ = self.get_card(card_id)?;
        self.db
            .conn()
            .execute(
                "UPDATE entity_card SET rejects = COALESCE(rejects, 0) + 1 WHERE id = ?1",
                params![card_id],
            )
            .map_err(|e| KbError::Storage(e.to_string()))?;
        self.insert_event(&CorrectionEvent {
            id: None,
            history_id: history_id.to_string(),
            wrong: String::new(),
            right: String::new(),
            card_id: Some(card_id.to_string()),
            app: None,
            project_id: None,
            created_at: now_secs(),
            status: "rejected".into(),
        })?;
        self.reload()?;
        Ok(())
    }

    pub fn learn_from_edit(
        &self,
        history_id: &str,
        before: &str,
        after: &str,
        app: Option<&str>,
        project_id: Option<&str>,
    ) -> Result<Option<CorrectionEvent>, KbError> {
        let cards = self.lock()?.cards.clone();
        let pairs = diff_pairs(before, after, &cards);
        let mut first = None;
        for (wrong, right) in pairs {
            let card_id = cards
                .iter()
                .find(|c| c.name == right || c.aliases.iter().any(|a| a.surface == right))
                .map(|c| c.id.clone());
            let ev = CorrectionEvent {
                id: None,
                history_id: history_id.to_string(),
                wrong: wrong.clone(),
                right: right.clone(),
                card_id: card_id.clone(),
                app: app.map(|s| s.to_string()),
                project_id: project_id.map(|s| s.to_string()),
                created_at: now_secs(),
                status: "pending".into(),
            };
            let id = self.insert_event(&ev)?;
            let count = self.count_pair(&wrong, &right)?;
            let mut stored = ev;
            stored.id = Some(id);
            if count >= LEARN_THRESHOLD {
                if let Some(cid) = &card_id {
                    self.add_misrecognition(cid, &wrong)?;
                    self.db
                        .conn()
                        .execute(
                            "UPDATE correction_event SET status = 'accepted', card_id = ?1
                             WHERE wrong = ?2 AND right = ?3 AND status = 'pending'",
                            params![cid, wrong, right],
                        )
                        .map_err(|e| KbError::Storage(e.to_string()))?;
                    stored.status = "accepted".into();
                }
            }
            if first.is_none() {
                first = Some(stored);
            }
        }
        if first.is_some() {
            self.reload()?;
        }
        Ok(first)
    }

    pub fn add_term(&self, surface: &str, card_id: Option<&str>) -> Result<EntityCard, KbError> {
        let surface = surface.trim();
        if surface.is_empty() {
            return Err(KbError::Invalid("surface is empty".into()));
        }
        if let Some(id) = card_id {
            let mut card = self.get_card(id)?;
            if card.name != surface && !card.aliases.iter().any(|a| a.surface == surface) {
                card.aliases
                    .push(EntityAlias::new(surface, "alias", "manual"));
            }
            return self.upsert_card(card);
        }
        if let Some(existing) = self.find_by_name(surface) {
            return Ok(existing);
        }
        let mut card = EntityCard::new("", surface);
        card.lang = if surface.chars().any(crate::pinyin::is_han) {
            Some("zh".into())
        } else {
            Some("en".into())
        };
        self.upsert_card(card)
    }

    pub fn insert_retrieval_log(&self, rows: &[RetrievalLogEntry]) -> Result<(), KbError> {
        let tx = self
            .db
            .conn()
            .unchecked_transaction()
            .map_err(|e| KbError::Storage(e.to_string()))?;
        for row in rows {
            tx.execute(
                "INSERT INTO retrieval_log
                    (history_id, phase, card_id, score, kept, created_at, tier, action, surface, start_off, end_off)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    row.history_id,
                    row.phase,
                    row.card_id,
                    row.score,
                    row.kept as i32,
                    row.created_at,
                    row.tier,
                    row.action,
                    row.surface,
                    row.start as i64,
                    row.end as i64,
                ],
            )
            .map_err(|e| KbError::Storage(e.to_string()))?;
        }
        tx.commit().map_err(|e| KbError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn retrieval_log(&self, history_id: &str) -> Result<Vec<RetrievalLogEntry>, KbError> {
        let mut stmt = self
            .db
            .conn()
            .prepare(
                "SELECT history_id, phase, card_id, score, tier, kept, action, surface, start_off, end_off, created_at
                 FROM retrieval_log WHERE history_id = ?1 ORDER BY score DESC",
            )
            .map_err(|e| KbError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params![history_id], |row| {
                Ok(RetrievalLogEntry {
                    history_id: row.get(0)?,
                    phase: row.get(1)?,
                    card_id: row.get(2)?,
                    score: row.get(3)?,
                    tier: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    kept: row.get::<_, i32>(5).unwrap_or(0) != 0,
                    action: row
                        .get::<_, Option<String>>(6)?
                        .unwrap_or_else(|| "drop".into()),
                    surface: row.get::<_, Option<String>>(7)?.unwrap_or_default(),
                    start: row.get::<_, Option<i64>>(8)?.unwrap_or(0) as usize,
                    end: row.get::<_, Option<i64>>(9)?.unwrap_or(0) as usize,
                    created_at: row.get(10)?,
                })
            })
            .map_err(|e| KbError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| KbError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    fn find_by_name(&self, name: &str) -> Option<EntityCard> {
        self.lock()
            .ok()?
            .cards
            .iter()
            .find(|c| c.name == name)
            .cloned()
    }

    fn add_misrecognition(&self, card_id: &str, surface: &str) -> Result<(), KbError> {
        let key = pinyin_key(surface);
        let key_param = if key.is_empty() { None } else { Some(key) };
        self.db
            .conn()
            .execute(
                "INSERT INTO entity_alias (card_id, surface, kind, pinyin_key, source, hits)
                 VALUES (?1, ?2, 'misrecognition', ?3, 'auto_learn', 0)
                 ON CONFLICT(card_id, surface) DO UPDATE SET
                    kind = 'misrecognition',
                    source = 'auto_learn',
                    pinyin_key = excluded.pinyin_key",
                params![card_id, surface, key_param],
            )
            .map_err(|e| KbError::Storage(e.to_string()))?;
        Ok(())
    }

    fn count_pair(&self, wrong: &str, right: &str) -> Result<u32, KbError> {
        let n: i64 = self
            .db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM correction_event
                 WHERE wrong = ?1 AND right = ?2 AND status != 'rejected'",
                params![wrong, right],
                |row| row.get(0),
            )
            .map_err(|e| KbError::Storage(e.to_string()))?;
        Ok(n as u32)
    }

    fn insert_event(&self, ev: &CorrectionEvent) -> Result<i64, KbError> {
        self.db
            .conn()
            .execute(
                "INSERT INTO correction_event
                    (history_id, wrong, right, card_id, app, project_id, created_at, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    ev.history_id,
                    ev.wrong,
                    ev.right,
                    ev.card_id,
                    ev.app,
                    ev.project_id,
                    ev.created_at,
                    ev.status
                ],
            )
            .map_err(|e| KbError::Storage(e.to_string()))?;
        Ok(self.db.conn().last_insert_rowid())
    }

    fn write_card(&self, card: &EntityCard, deleted: bool) -> Result<(), KbError> {
        let links = serde_json::to_string(&card.links).unwrap_or_else(|_| "[]".into());
        let tags = serde_json::to_string(&card.project_tags).unwrap_or_else(|_| "[]".into());
        let tx = self
            .db
            .conn()
            .unchecked_transaction()
            .map_err(|e| KbError::Storage(e.to_string()))?;
        tx.execute(
            "INSERT INTO entity_card
                (id, name, description, lang, links, privacy_scope, created_at, updated_at, deleted, project_tags)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                description = excluded.description,
                lang = excluded.lang,
                links = excluded.links,
                privacy_scope = excluded.privacy_scope,
                updated_at = excluded.updated_at,
                deleted = excluded.deleted,
                project_tags = excluded.project_tags",
            params![
                card.id,
                card.name,
                card.description,
                card.lang,
                links,
                card.privacy_scope.as_str(),
                card.created_at,
                card.updated_at,
                deleted as i32,
                tags,
            ],
        )
        .map_err(|e| KbError::Storage(e.to_string()))?;
        tx.execute(
            "DELETE FROM entity_alias WHERE card_id = ?1",
            params![card.id],
        )
        .map_err(|e| KbError::Storage(e.to_string()))?;
        for alias in &card.aliases {
            tx.execute(
                "INSERT INTO entity_alias (card_id, surface, kind, pinyin_key, source, hits)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    card.id,
                    alias.surface,
                    alias.kind,
                    alias.pinyin_key,
                    alias.source,
                    alias.hits
                ],
            )
            .map_err(|e| KbError::Storage(e.to_string()))?;
        }
        tx.execute(
            "DELETE FROM card_project WHERE card_id = ?1",
            params![card.id],
        )
        .map_err(|e| KbError::Storage(e.to_string()))?;
        for tag in &card.project_tags {
            tx.execute(
                "INSERT OR IGNORE INTO project (id, name, match_rules) VALUES (?1, ?1, NULL)",
                params![tag],
            )
            .map_err(|e| KbError::Storage(e.to_string()))?;
            tx.execute(
                "INSERT OR IGNORE INTO card_project (card_id, project_id) VALUES (?1, ?2)",
                params![card.id, tag],
            )
            .map_err(|e| KbError::Storage(e.to_string()))?;
        }
        tx.commit().map_err(|e| KbError::Storage(e.to_string()))?;
        Ok(())
    }

    fn reload(&self) -> Result<(), KbError> {
        let cards = load_cards(&self.db)?;
        let mut stats = HashMap::new();
        for card in &cards {
            let (hits, rejects) = card_counters(&self.db, &card.id)?;
            stats.insert(card.id.clone(), CardStats { hits, rejects });
        }
        let index = Arc::new(MatcherIndex::build(&cards));
        let mut mem = self.lock()?;
        mem.cards = cards;
        mem.stats = stats;
        mem.index = index;
        Ok(())
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Mem>, KbError> {
        self.mem.lock().map_err(|e| KbError::Storage(e.to_string()))
    }
}

fn card_counters(db: &Database, id: &str) -> Result<(u32, u32), KbError> {
    let row: Option<(i64, i64)> = db
        .conn()
        .query_row(
            "SELECT COALESCE(hits, 0), COALESCE(rejects, 0) FROM entity_card WHERE id = ?1",
            params![id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|e| KbError::Storage(e.to_string()))?;
    Ok(row
        .map(|(h, r)| (h.max(0) as u32, r.max(0) as u32))
        .unwrap_or((0, 0)))
}

fn load_cards(db: &Database) -> Result<Vec<EntityCard>, KbError> {
    let mut stmt = db
        .conn()
        .prepare(
            "SELECT id, name, description, lang, links, privacy_scope, created_at, updated_at, project_tags
             FROM entity_card WHERE deleted = 0 ORDER BY name",
        )
        .map_err(|e| KbError::Storage(e.to_string()))?;
    let card_rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<i64>>(6)?,
                row.get::<_, Option<i64>>(7)?,
                row.get::<_, Option<String>>(8)?,
            ))
        })
        .map_err(|e| KbError::Storage(e.to_string()))?;
    let mut cards = Vec::new();
    for row in card_rows {
        let (id, name, description, lang, links, privacy, created, updated, tags) =
            row.map_err(|e| KbError::Storage(e.to_string()))?;
        let aliases = load_aliases(db, &id)?;
        cards.push(EntityCard {
            id,
            name,
            aliases,
            description: description.unwrap_or_default(),
            project_tags: parse_string_list(tags.as_deref()),
            lang,
            links: parse_string_list(links.as_deref()),
            privacy_scope: PrivacyScope::parse(privacy.as_deref().unwrap_or("global")),
            created_at: created.unwrap_or(0),
            updated_at: updated.unwrap_or(0),
        });
    }
    Ok(cards)
}

fn load_aliases(db: &Database, card_id: &str) -> Result<Vec<EntityAlias>, KbError> {
    let mut stmt = db
        .conn()
        .prepare(
            "SELECT surface, kind, pinyin_key, source, hits FROM entity_alias WHERE card_id = ?1 ORDER BY surface",
        )
        .map_err(|e| KbError::Storage(e.to_string()))?;
    let rows = stmt
        .query_map(params![card_id], |row| {
            Ok(EntityAlias {
                surface: row.get(0)?,
                kind: row.get(1)?,
                pinyin_key: row.get(2)?,
                source: row
                    .get::<_, Option<String>>(3)?
                    .unwrap_or_else(|| "manual".into()),
                hits: row.get::<_, Option<i64>>(4)?.unwrap_or(0).max(0) as u32,
            })
        })
        .map_err(|e| KbError::Storage(e.to_string()))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| KbError::Storage(e.to_string()))?);
    }
    Ok(out)
}

fn parse_string_list(raw: Option<&str>) -> Vec<String> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(items)) => items
            .into_iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

fn split_pipe(raw: &str) -> Vec<String> {
    raw.split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> KbStore {
        KbStore::open(Database::open_in_memory().unwrap()).unwrap()
    }

    #[test]
    fn csv_round_trip_and_pinyin_keys() {
        let kb = store();
        let csv = "\
name,aliases,misrecognitions,description,project_tags,lang,privacy_scope
通富微电,通富|TFME,通付微电,半导体封测公司,投研,zh,global
PilotDeck,,,用户的项目代号,PilotDeck,en,global
";
        let report = kb.import_csv(csv).unwrap();
        assert_eq!(report.inserted, 2);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        let card = kb
            .list_cards(CardQuery {
                search: Some("通富".into()),
                ..CardQuery::default()
            })
            .unwrap();
        assert_eq!(card.len(), 1);
        let tf = &card[0];
        let mis = tf.aliases.iter().find(|a| a.surface == "通付微电").unwrap();
        assert_eq!(mis.pinyin_key.as_deref(), Some("tong fu wei dian"));
        assert_eq!(mis.kind, "misrecognition");
        let exported = kb.export_csv().unwrap();
        let kb2 = store();
        let again = kb2.import_csv(&exported).unwrap();
        assert_eq!(again.inserted, 2, "{exported}");
        let names: Vec<_> = kb2
            .list_cards(CardQuery::all())
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert!(names.contains(&"通富微电".to_string()));
        assert!(names.contains(&"PilotDeck".to_string()));
    }

    #[test]
    fn learning_threshold_writes_misrecognition() {
        let kb = store();
        let card = kb.upsert_card(EntityCard::new("", "通富微电")).unwrap();
        let first = kb
            .learn_from_edit("h1", "通付微电", "通富微电", None, None)
            .unwrap()
            .unwrap();
        assert_eq!(first.status, "pending");
        let again = kb.get_card(&card.id).unwrap();
        assert!(again.aliases.iter().all(|a| a.surface != "通付微电"));
        let second = kb
            .learn_from_edit("h2", "通付微电", "通富微电", None, None)
            .unwrap()
            .unwrap();
        assert_eq!(second.status, "accepted");
        let card = kb.get_card(&card.id).unwrap();
        let mis = card
            .aliases
            .iter()
            .find(|a| a.surface == "通付微电")
            .unwrap();
        assert_eq!(mis.kind, "misrecognition");
        assert_eq!(mis.source, "auto_learn");
    }

    #[test]
    fn soft_delete_drops_card_from_index() {
        let kb = store();
        let card = kb.upsert_card(EntityCard::new("x", "PilotDeck")).unwrap();
        kb.delete_card(&card.id).unwrap();
        assert!(kb.get_card(&card.id).is_err());
        assert!(kb.list_cards(CardQuery::all()).unwrap().is_empty());
    }
}
