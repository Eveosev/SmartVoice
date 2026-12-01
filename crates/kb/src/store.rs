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
use crate::pinyin::{normalize_card_key, tidy_surface};
use crate::pinyin_key;
use crate::retrieval::RetrievalLogEntry;
use crate::KbError;

const NAME_KEY_INDEX: &str = "\
CREATE UNIQUE INDEX IF NOT EXISTS idx_entity_card_name_key
ON entity_card(name_key)
WHERE deleted = 0 AND name_key IS NOT NULL AND name_key != ''";

/// A live card already owns this name or surface.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DuplicateHit {
    pub existing_id: String,
    pub name: String,
    /// Set when the clash is an alias/misrecognition on the draft, not the canonical name.
    #[serde(default)]
    pub surface: Option<String>,
}

struct Mem {
    index: Arc<MatcherIndex>,
    cards: Vec<EntityCard>,
    stats: HashMap<String, CardStats>,
}

pub struct KbStore {
    db: Database,
    mem: Mutex<Mem>,
}

/// Filter already-loaded cards. Callers that cannot take the engine lock use
/// this on a snapshot instead of waiting.
pub fn select_cards(cards: &[EntityCard], q: &CardQuery) -> Vec<EntityCard> {
    let needle = q.search.as_deref().map(|s| s.to_lowercase());
    let mut out: Vec<EntityCard> = cards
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
    out
}

impl KbStore {
    pub fn open(db: Database) -> Result<Self, KbError> {
        dedupe_names(&db)?;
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

    /// Commit related card and history writes together. Exclusive access keeps
    /// the intermediate matching index private until the operation finishes.
    pub fn edit_atomically<T, E>(
        &mut self,
        edit: impl FnOnce(&Self) -> Result<T, E>,
    ) -> Result<T, E>
    where
        E: From<KbError>,
    {
        let result = {
            let tx = self
                .db
                .conn()
                .unchecked_transaction()
                .map_err(|err| KbError::Storage(err.to_string()))?;
            edit(self).and_then(|value| {
                tx.commit()
                    .map_err(|err| KbError::Storage(err.to_string()))?;
                Ok(value)
            })
        };
        if result.is_err() {
            // Card updates refreshed the index against uncommitted rows.
            // The transaction has now rolled back; rebuild it from committed data.
            self.reload()?;
        }
        result
    }

    pub fn list_cards(&self, q: CardQuery) -> Result<Vec<EntityCard>, KbError> {
        let mem = self.lock()?;
        Ok(select_cards(&mem.cards, &q))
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
        prepare_card(&mut card)?;
        let cards = self.lock()?.cards.clone();
        if let Some(hit) = duplicate_hit(
            &cards,
            &card.name,
            &alias_surfaces(&card),
            Some(card.id.as_str()),
        ) {
            return Err(hit_to_error(hit));
        }
        self.write_card(&card, false)?;
        self.reload()?;
        self.get_card(&card.id)
    }

    /// Live check used by the Hub while the name or aliases are being typed.
    pub fn find_duplicate(
        &self,
        name: &str,
        aliases: &[String],
        misrecognitions: &[String],
        exclude_id: Option<&str>,
    ) -> Result<Option<DuplicateHit>, KbError> {
        let cards = self.lock()?.cards.clone();
        let mut surfaces: Vec<&str> = aliases.iter().map(String::as_str).collect();
        surfaces.extend(misrecognitions.iter().map(String::as_str));
        Ok(duplicate_hit(&cards, name, &surfaces, exclude_id))
    }

    pub fn delete_card(&self, id: &str) -> Result<(), KbError> {
        let n = self
            .db
            .conn()
            .execute(
                "UPDATE entity_card SET deleted = 1, name_key = NULL, updated_at = ?1 WHERE id = ?2 AND deleted = 0",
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
            let name = tidy_surface(rec.get(0).unwrap_or(""));
            if name.is_empty() || normalize_card_key(&name).is_empty() {
                report.skipped += 1;
                report.errors.push(format!("row {}: empty name", i + 2));
                continue;
            }
            let aliases = split_pipe(rec.get(1).unwrap_or(""));
            let mis = split_pipe(rec.get(2).unwrap_or(""));
            let tags = split_pipe(rec.get(4).unwrap_or(""));
            let description = clip_description(rec.get(3).unwrap_or(""));
            let lang = rec.get(5).unwrap_or("").trim();
            let privacy = PrivacyScope::parse(rec.get(6).unwrap_or("global"));
            let existing = self.find_by_key(&normalize_card_key(&name));
            if existing.is_none() {
                if let Some(owner) = self.surface_owner(&name, None) {
                    report.skipped += 1;
                    report.errors.push(format!(
                        "row {}: “{name}”已属于词条“{}”",
                        i + 2,
                        owner.name
                    ));
                    continue;
                }
            }
            let mut card = existing
                .clone()
                .unwrap_or_else(|| EntityCard::new("", &name));
            let was_new = existing.is_none();
            if was_new {
                card.name = name.clone();
                card.description = description;
                card.lang = if lang.is_empty() {
                    None
                } else {
                    Some(lang.to_string())
                };
                card.privacy_scope = privacy;
                card.aliases = Vec::new();
                card.project_tags.clear();
            } else if card.description.is_empty() && !description.is_empty() {
                card.description = description;
            }
            for tag in tags {
                if !card.project_tags.iter().any(|t| t == &tag) {
                    card.project_tags.push(tag);
                }
            }
            let mut row_errors = Vec::new();
            self.union_surfaces(
                &mut card,
                aliases.iter().map(|s| (s.as_str(), "alias")),
                &mut row_errors,
            );
            self.union_surfaces(
                &mut card,
                mis.iter().map(|s| (s.as_str(), "misrecognition")),
                &mut row_errors,
            );
            for err in &row_errors {
                report.errors.push(format!("row {}: {err}", i + 2));
            }
            match self.upsert_card(card) {
                Ok(_) => {
                    if was_new {
                        report.inserted += 1;
                        report.created += 1;
                    } else {
                        report.merged += 1;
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
            let available = card_id.as_ref().is_some_and(|cid| {
                self.surface_owner(&wrong, None)
                    .is_none_or(|owner| owner.existing_id == *cid)
            });
            if count >= LEARN_THRESHOLD && available {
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

    /// Confirm a specific history edit without waiting for a second occurrence.
    pub fn confirm_correction(&self, id: i64) -> Result<(), KbError> {
        let tx = self.db.conn().unchecked_transaction()?;
        let (card_id, wrong, right, status): (Option<String>, String, String, String) = tx
            .query_row(
                "SELECT card_id, wrong, right, status FROM correction_event WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
        if status == "accepted" {
            return Ok(());
        }
        let card_id = card_id.ok_or_else(|| KbError::Invalid("纠正未关联词条".into()))?;
        let target = self.get_card(&card_id)?;
        if status != "pending" || !target.surfaces().any(|s| s == right) {
            return Err(KbError::Invalid("词条已变更，请重新确认".into()));
        }
        if let Some(owner) = self.surface_owner(&wrong, None) {
            if owner.existing_id != card_id {
                return Err(KbError::DuplicateSurface {
                    existing_id: owner.existing_id,
                    name: owner.name,
                    surface: wrong,
                });
            }
        } else {
            self.add_misrecognition(&card_id, &wrong)?;
        }
        tx.execute(
            "UPDATE correction_event SET status = 'accepted' WHERE id = ?1",
            [id],
        )?;
        tx.commit()?;
        self.reload()?;
        Ok(())
    }

    pub fn add_term(&self, surface: &str, card_id: Option<&str>) -> Result<EntityCard, KbError> {
        let surface = tidy_surface(surface);
        if surface.is_empty() || normalize_card_key(&surface).is_empty() {
            return Err(KbError::Invalid("surface is empty".into()));
        }
        if let Some(owner) = self.surface_owner(&surface, None) {
            if let Some(id) = card_id {
                if id != owner.existing_id {
                    return Err(KbError::DuplicateSurface {
                        existing_id: owner.existing_id,
                        name: owner.name,
                        surface,
                    });
                }
            }
            self.bump_hits(&owner.existing_id, owner.alias_surface.as_deref())?;
            return self.get_card(&owner.existing_id);
        }
        if let Some(id) = card_id {
            let mut card = self.get_card(id)?;
            card.aliases
                .push(EntityAlias::new(surface, "alias", "manual"));
            return self.upsert_card(card);
        }
        let mut card = EntityCard::new("", surface);
        card.lang = if card.name.chars().any(crate::pinyin::is_han) {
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

    fn find_by_key(&self, key: &str) -> Option<EntityCard> {
        if key.is_empty() {
            return None;
        }
        self.lock()
            .ok()?
            .cards
            .iter()
            .find(|c| normalize_card_key(&c.name) == key)
            .cloned()
    }

    fn surface_owner(&self, surface: &str, exclude_id: Option<&str>) -> Option<SurfaceOwner> {
        let cards = self.lock().ok()?;
        find_surface_owner(&cards.cards, surface, exclude_id)
    }

    fn union_surfaces<'a>(
        &self,
        card: &mut EntityCard,
        surfaces: impl Iterator<Item = (&'a str, &'a str)>,
        errors: &mut Vec<String>,
    ) {
        let name_key = normalize_card_key(&card.name);
        for (surface, kind) in surfaces {
            let surface = tidy_surface(surface);
            let key = normalize_card_key(&surface);
            if surface.is_empty() || key.is_empty() || key == name_key {
                continue;
            }
            if card
                .aliases
                .iter()
                .any(|a| normalize_card_key(&a.surface) == key)
            {
                continue;
            }
            if let Some(owner) = self.surface_owner(&surface, Some(card.id.as_str())) {
                errors.push(format!("“{surface}”已属于词条“{}”", owner.name));
                continue;
            }
            card.aliases.push(EntityAlias::new(surface, kind, "import"));
        }
    }

    fn bump_hits(&self, card_id: &str, alias_surface: Option<&str>) -> Result<(), KbError> {
        self.db
            .conn()
            .execute(
                "UPDATE entity_card SET hits = COALESCE(hits, 0) + 1 WHERE id = ?1",
                params![card_id],
            )
            .map_err(|e| KbError::Storage(e.to_string()))?;
        if let Some(surface) = alias_surface {
            self.db
                .conn()
                .execute(
                    "UPDATE entity_alias SET hits = COALESCE(hits, 0) + 1
                     WHERE card_id = ?1 AND surface = ?2",
                    params![card_id, surface],
                )
                .map_err(|e| KbError::Storage(e.to_string()))?;
        }
        self.reload()?;
        Ok(())
    }

    fn add_misrecognition(&self, card_id: &str, surface: &str) -> Result<(), KbError> {
        let surface = tidy_surface(surface);
        if surface.is_empty() {
            return Ok(());
        }
        if let Some(owner) = self.surface_owner(&surface, None) {
            if owner.existing_id == card_id {
                self.bump_hits(card_id, owner.alias_surface.as_deref())?;
            } else {
                self.bump_hits(&owner.existing_id, owner.alias_surface.as_deref())?;
            }
            return Ok(());
        }
        let target = self.get_card(card_id)?;
        if normalize_card_key(&target.name) == normalize_card_key(&surface) {
            self.bump_hits(card_id, None)?;
            return Ok(());
        }
        let key = pinyin_key(&surface);
        let key_param = if key.is_empty() { None } else { Some(key) };
        self.db
            .conn()
            .execute(
                "INSERT INTO entity_alias (card_id, surface, kind, pinyin_key, source, hits)
                 VALUES (?1, ?2, 'misrecognition', ?3, 'auto_learn', 1)
                 ON CONFLICT(card_id, surface) DO UPDATE SET
                    kind = 'misrecognition',
                    source = 'auto_learn',
                    pinyin_key = excluded.pinyin_key,
                    hits = COALESCE(entity_alias.hits, 0) + 1",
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
                "SELECT COUNT(DISTINCT history_id) FROM correction_event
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
        let conn = self.db.conn();
        if !conn.is_autocommit() {
            return Self::write_card_rows(conn, card, deleted);
        }
        let tx = conn
            .unchecked_transaction()
            .map_err(|e| KbError::Storage(e.to_string()))?;
        Self::write_card_rows(&tx, card, deleted)?;
        tx.commit().map_err(|e| KbError::Storage(e.to_string()))
    }

    fn write_card_rows(
        conn: &rusqlite::Connection,
        card: &EntityCard,
        deleted: bool,
    ) -> Result<(), KbError> {
        let links = serde_json::to_string(&card.links).unwrap_or_else(|_| "[]".into());
        let tags = serde_json::to_string(&card.project_tags).unwrap_or_else(|_| "[]".into());
        let name_key = if deleted {
            None
        } else {
            Some(normalize_card_key(&card.name))
        };
        conn.execute(
            "INSERT INTO entity_card
                (id, name, description, lang, links, privacy_scope, created_at, updated_at, deleted, project_tags, name_key)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                description = excluded.description,
                lang = excluded.lang,
                links = excluded.links,
                privacy_scope = excluded.privacy_scope,
                updated_at = excluded.updated_at,
                deleted = excluded.deleted,
                project_tags = excluded.project_tags,
                name_key = excluded.name_key",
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
                name_key,
            ],
        )
        .map_err(|e| KbError::Storage(e.to_string()))?;
        conn.execute(
            "DELETE FROM entity_alias WHERE card_id = ?1",
            params![card.id],
        )
        .map_err(|e| KbError::Storage(e.to_string()))?;
        for alias in &card.aliases {
            conn.execute(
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
        conn.execute(
            "DELETE FROM card_project WHERE card_id = ?1",
            params![card.id],
        )
        .map_err(|e| KbError::Storage(e.to_string()))?;
        for tag in &card.project_tags {
            conn.execute(
                "INSERT OR IGNORE INTO project (id, name, match_rules) VALUES (?1, ?1, NULL)",
                params![tag],
            )
            .map_err(|e| KbError::Storage(e.to_string()))?;
            conn.execute(
                "INSERT OR IGNORE INTO card_project (card_id, project_id) VALUES (?1, ?2)",
                params![card.id, tag],
            )
            .map_err(|e| KbError::Storage(e.to_string()))?;
        }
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

fn prepare_card(card: &mut EntityCard) -> Result<(), KbError> {
    card.name = tidy_surface(&card.name);
    let name_key = normalize_card_key(&card.name);
    if card.name.is_empty() || name_key.is_empty() {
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
    let mut seen = Vec::new();
    let mut kept = Vec::new();
    for mut alias in std::mem::take(&mut card.aliases) {
        alias.surface = tidy_surface(&alias.surface);
        let key = normalize_card_key(&alias.surface);
        if alias.surface.is_empty() || key.is_empty() || key == name_key || seen.contains(&key) {
            continue;
        }
        seen.push(key);
        if alias.kind != "misrecognition" {
            alias.kind = "alias".into();
        }
        if alias.source.is_empty() {
            alias.source = "manual".into();
        }
        if alias.pinyin_key.as_deref().unwrap_or("").is_empty() {
            let py = pinyin_key(&alias.surface);
            alias.pinyin_key = if py.is_empty() { None } else { Some(py) };
        }
        kept.push(alias);
    }
    card.aliases = kept;
    Ok(())
}

fn alias_surfaces(card: &EntityCard) -> Vec<&str> {
    card.aliases.iter().map(|a| a.surface.as_str()).collect()
}

struct SurfaceOwner {
    existing_id: String,
    name: String,
    alias_surface: Option<String>,
}

fn find_surface_owner(
    cards: &[EntityCard],
    surface: &str,
    exclude_id: Option<&str>,
) -> Option<SurfaceOwner> {
    let key = normalize_card_key(surface);
    if key.is_empty() {
        return None;
    }
    for card in cards {
        if exclude_id.is_some_and(|id| !id.trim().is_empty() && id.trim() == card.id.as_str()) {
            continue;
        }
        if normalize_card_key(&card.name) == key {
            return Some(SurfaceOwner {
                existing_id: card.id.clone(),
                name: card.name.clone(),
                alias_surface: None,
            });
        }
        for alias in &card.aliases {
            if normalize_card_key(&alias.surface) == key {
                return Some(SurfaceOwner {
                    existing_id: card.id.clone(),
                    name: card.name.clone(),
                    alias_surface: Some(alias.surface.clone()),
                });
            }
        }
    }
    None
}

fn duplicate_hit(
    cards: &[EntityCard],
    name: &str,
    extra_surfaces: &[&str],
    exclude_id: Option<&str>,
) -> Option<DuplicateHit> {
    let name_key = normalize_card_key(name);
    if !name_key.is_empty() {
        if let Some(owner) = find_surface_owner(cards, name, exclude_id) {
            return Some(DuplicateHit {
                existing_id: owner.existing_id,
                name: owner.name,
                surface: None,
            });
        }
    }
    for surface in extra_surfaces {
        let tidy = tidy_surface(surface);
        let key = normalize_card_key(&tidy);
        if tidy.is_empty() || key.is_empty() || key == name_key {
            continue;
        }
        if let Some(owner) = find_surface_owner(cards, &tidy, exclude_id) {
            return Some(DuplicateHit {
                existing_id: owner.existing_id,
                name: owner.name,
                surface: Some(tidy),
            });
        }
    }
    None
}

fn hit_to_error(hit: DuplicateHit) -> KbError {
    match hit.surface {
        None => KbError::DuplicateCard {
            existing_id: hit.existing_id,
            name: hit.name,
        },
        Some(surface) => KbError::DuplicateSurface {
            existing_id: hit.existing_id,
            name: hit.name,
            surface,
        },
    }
}

struct RawCard {
    id: String,
    name: String,
    description: String,
    project_tags: String,
    links: String,
    hits: i64,
    rejects: i64,
    created_at: i64,
}

fn dedupe_names(db: &Database) -> Result<(), KbError> {
    let mut stmt = db
        .conn()
        .prepare(
            "SELECT id, name, COALESCE(description, ''), COALESCE(project_tags, '[]'),
                    COALESCE(links, '[]'), COALESCE(hits, 0), COALESCE(rejects, 0),
                    COALESCE(created_at, 0)
             FROM entity_card WHERE COALESCE(deleted, 0) = 0",
        )
        .map_err(|e| KbError::Storage(e.to_string()))?;
    let rows = stmt
        .query_map([], |row| {
            Ok(RawCard {
                id: row.get(0)?,
                name: row.get(1)?,
                description: row.get(2)?,
                project_tags: row.get(3)?,
                links: row.get(4)?,
                hits: row.get(5)?,
                rejects: row.get(6)?,
                created_at: row.get(7)?,
            })
        })
        .map_err(|e| KbError::Storage(e.to_string()))?;
    let mut groups: HashMap<String, Vec<RawCard>> = HashMap::new();
    for row in rows {
        let card = row.map_err(|e| KbError::Storage(e.to_string()))?;
        let key = normalize_card_key(&card.name);
        if key.is_empty() {
            continue;
        }
        groups.entry(key).or_default().push(card);
    }
    for (key, mut group) in groups {
        group.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        let keeper = group[0].id.clone();
        let mut description = group[0].description.clone();
        let mut tags = parse_string_list(Some(&group[0].project_tags));
        let mut links = parse_string_list(Some(&group[0].links));
        let mut hits = group[0].hits;
        let mut rejects = group[0].rejects;
        for donor in group.iter().skip(1) {
            hits += donor.hits;
            rejects += donor.rejects;
            if description.trim().is_empty() && !donor.description.trim().is_empty() {
                description.clone_from(&donor.description);
            }
            for tag in parse_string_list(Some(&donor.project_tags)) {
                if !tags.contains(&tag) {
                    tags.push(tag);
                }
            }
            for link in parse_string_list(Some(&donor.links)) {
                if !links.contains(&link) {
                    links.push(link);
                }
            }
            move_aliases(db, &keeper, &donor.id)?;
            reassign_card_id(db, &keeper, &donor.id)?;
            db.conn()
                .execute(
                    "UPDATE entity_card SET deleted = 1, name_key = NULL, updated_at = ?1 WHERE id = ?2",
                    params![now_secs(), donor.id],
                )
                .map_err(|e| KbError::Storage(e.to_string()))?;
        }
        let tags_json = serde_json::to_string(&tags).unwrap_or_else(|_| "[]".into());
        let links_json = serde_json::to_string(&links).unwrap_or_else(|_| "[]".into());
        db.conn()
            .execute(
                "UPDATE entity_card
                 SET name_key = ?1, description = ?2, project_tags = ?3, links = ?4,
                     hits = ?5, rejects = ?6
                 WHERE id = ?7",
                params![
                    key,
                    description,
                    tags_json,
                    links_json,
                    hits,
                    rejects,
                    keeper
                ],
            )
            .map_err(|e| KbError::Storage(e.to_string()))?;
    }
    db.conn()
        .execute_batch(NAME_KEY_INDEX)
        .map_err(|e| KbError::Storage(e.to_string()))?;
    Ok(())
}

fn move_aliases(db: &Database, keeper: &str, donor: &str) -> Result<(), KbError> {
    let keeper_name: String = db
        .conn()
        .query_row(
            "SELECT name FROM entity_card WHERE id = ?1",
            params![keeper],
            |row| row.get(0),
        )
        .map_err(|e| KbError::Storage(e.to_string()))?;
    let keeper_key = normalize_card_key(&keeper_name);
    let mut existing: HashMap<String, String> = HashMap::new();
    {
        let mut stmt = db
            .conn()
            .prepare("SELECT surface FROM entity_alias WHERE card_id = ?1")
            .map_err(|e| KbError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params![keeper], |row| row.get::<_, String>(0))
            .map_err(|e| KbError::Storage(e.to_string()))?;
        for row in rows {
            let surface = row.map_err(|e| KbError::Storage(e.to_string()))?;
            existing.insert(normalize_card_key(&surface), surface);
        }
    }
    let donor_aliases = {
        let mut stmt = db
            .conn()
            .prepare(
                "SELECT surface, kind, pinyin_key, COALESCE(source, 'manual'), COALESCE(hits, 0)
                 FROM entity_alias WHERE card_id = ?1",
            )
            .map_err(|e| KbError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params![donor], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            })
            .map_err(|e| KbError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| KbError::Storage(e.to_string()))?);
        }
        out
    };
    for (surface, kind, pinyin, source, hits) in donor_aliases {
        let key = normalize_card_key(&surface);
        if key.is_empty() || key == keeper_key {
            continue;
        }
        if let Some(kept) = existing.get(&key) {
            db.conn()
                .execute(
                    "UPDATE entity_alias SET hits = COALESCE(hits, 0) + ?1
                     WHERE card_id = ?2 AND surface = ?3",
                    params![hits, keeper, kept],
                )
                .map_err(|e| KbError::Storage(e.to_string()))?;
            continue;
        }
        db.conn()
            .execute(
                "INSERT INTO entity_alias (card_id, surface, kind, pinyin_key, source, hits)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![keeper, surface, kind, pinyin, source, hits],
            )
            .map_err(|e| KbError::Storage(e.to_string()))?;
        existing.insert(key, surface);
    }
    db.conn()
        .execute(
            "DELETE FROM entity_alias WHERE card_id = ?1",
            params![donor],
        )
        .map_err(|e| KbError::Storage(e.to_string()))?;
    Ok(())
}

fn reassign_card_id(db: &Database, keeper: &str, donor: &str) -> Result<(), KbError> {
    db.conn()
        .execute(
            "UPDATE correction_event SET card_id = ?1 WHERE card_id = ?2",
            params![keeper, donor],
        )
        .map_err(|e| KbError::Storage(e.to_string()))?;
    db.conn()
        .execute(
            "UPDATE retrieval_log SET card_id = ?1 WHERE card_id = ?2",
            params![keeper, donor],
        )
        .map_err(|e| KbError::Storage(e.to_string()))?;
    db.conn()
        .execute(
            "INSERT OR IGNORE INTO card_project (card_id, project_id)
             SELECT ?1, project_id FROM card_project WHERE card_id = ?2",
            params![keeper, donor],
        )
        .map_err(|e| KbError::Storage(e.to_string()))?;
    db.conn()
        .execute(
            "DELETE FROM card_project WHERE card_id = ?1",
            params![donor],
        )
        .map_err(|e| KbError::Storage(e.to_string()))?;
    Ok(())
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
    use rusqlite::params;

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
    fn confirm_history_edit_preserves_spaces_and_is_idempotent() {
        let kb = store();
        let card = kb.upsert_card(EntityCard::new("", "AmberAtlas")).unwrap();
        let event = kb
            .learn_from_edit(
                "h1",
                "open amber atlas today",
                "open AmberAtlas today",
                None,
                None,
            )
            .unwrap()
            .unwrap();
        assert_eq!(event.wrong, "amber atlas");
        assert_eq!(event.card_id.as_deref(), Some(card.id.as_str()));
        let id = event.id.unwrap();
        kb.confirm_correction(id).unwrap();
        kb.confirm_correction(id).unwrap();
        let learned = kb.get_card(&card.id).unwrap();
        assert_eq!(learned.aliases.len(), 1);
        assert_eq!(learned.aliases[0].surface, "amber atlas");
        let out = kb
            .retrieve(
                &crate::Transcript {
                    text: "open amber atlas".into(),
                    ..Default::default()
                },
                &Default::default(),
            )
            .unwrap();
        assert_eq!(out.rewritten_preview, "open AmberAtlas");
    }

    #[test]
    fn soft_delete_drops_card_from_index() {
        let kb = store();
        let card = kb.upsert_card(EntityCard::new("x", "PilotDeck")).unwrap();
        kb.delete_card(&card.id).unwrap();
        assert!(kb.get_card(&card.id).is_err());
        assert!(kb.list_cards(CardQuery::all()).unwrap().is_empty());
        kb.upsert_card(EntityCard::new("", "PilotDeck")).unwrap();
        assert_eq!(kb.list_cards(CardQuery::all()).unwrap().len(), 1);
    }

    #[test]
    fn rejects_duplicate_names_and_surfaces() {
        let kb = store();
        let first = kb.upsert_card(EntityCard::new("", "通富微电")).unwrap();
        let err = kb
            .upsert_card(EntityCard::new("", "  通富微电 "))
            .unwrap_err();
        match &err {
            KbError::DuplicateCard { existing_id, name } => {
                assert_eq!(existing_id, &first.id);
                assert_eq!(name, "通富微电");
            }
            other => panic!("expected DuplicateCard, got {other}"),
        }
        let payload = serde_json::to_value(crate::CardCommandError::from(&err)).unwrap();
        assert_eq!(payload["kind"], "duplicate_card");
        assert_eq!(payload["existing_id"], first.id);
        assert_eq!(payload["name"], "通富微电");

        let pilot = kb.upsert_card(EntityCard::new("", "PilotDeck")).unwrap();
        let err = kb
            .upsert_card(EntityCard::new("", "pilotdeck"))
            .unwrap_err();
        assert!(matches!(err, KbError::DuplicateCard { name, .. } if name == "PilotDeck"));
        let err = kb.upsert_card(EntityCard::new("", "電腦")).unwrap();
        let again = kb.upsert_card(EntityCard::new("", "电脑")).unwrap_err();
        assert!(matches!(again, KbError::DuplicateCard { name, .. } if name == err.name));

        let mut with_alias = kb.get_card(&first.id).unwrap();
        with_alias
            .aliases
            .push(EntityAlias::new("通富", "alias", "manual"));
        kb.upsert_card(with_alias).unwrap();
        let err = kb.upsert_card(EntityCard::new("", "通富")).unwrap_err();
        assert!(matches!(
            err,
            KbError::DuplicateCard { name, .. } if name == "通富微电"
        ));
        let mut other = EntityCard::new("", "别家公司");
        other
            .aliases
            .push(EntityAlias::new("TFME", "alias", "manual"));
        let mut tf = kb.get_card(&first.id).unwrap();
        tf.aliases.push(EntityAlias::new("TFME", "alias", "manual"));
        kb.upsert_card(tf).unwrap();
        let err = kb.upsert_card(other).unwrap_err();
        match err {
            KbError::DuplicateSurface { name, surface, .. } => {
                assert_eq!(name, "通富微电");
                assert_eq!(surface, "TFME");
            }
            other => panic!("expected DuplicateSurface, got {other}"),
        }
        assert_eq!(kb.list_cards(CardQuery::all()).unwrap().len(), 3);
        let _ = pilot;
    }

    #[test]
    fn csv_import_merges_same_normalized_name() {
        let kb = store();
        let csv = "\
name,aliases,misrecognitions,description,project_tags,lang,privacy_scope
通富微电,通富,,半导体封测公司,投研,zh,global
通富微电,TFME,通付微电,,半导体,zh,global
pilotdeck,,,用户的项目代号,PilotDeck,en,global
PilotDeck,PD,,,PilotDeck,en,global
";
        let report = kb.import_csv(csv).unwrap();
        assert_eq!(report.inserted, 2, "{report:?}");
        assert_eq!(report.created, 2);
        assert_eq!(report.merged, 2);
        assert_eq!(report.skipped, 0, "{:?}", report.errors);
        let cards = kb.list_cards(CardQuery::all()).unwrap();
        assert_eq!(cards.len(), 2);
        let tf = cards.iter().find(|c| c.name == "通富微电").unwrap();
        let surfaces: Vec<_> = tf.aliases.iter().map(|a| a.surface.as_str()).collect();
        assert!(surfaces.contains(&"通富"));
        assert!(surfaces.contains(&"TFME"));
        assert!(surfaces.contains(&"通付微电"));
        assert!(tf.project_tags.iter().any(|t| t == "投研"));
        assert!(tf.project_tags.iter().any(|t| t == "半导体"));
    }

    #[test]
    fn migration_merges_duplicate_rows_into_oldest() {
        let db = Database::open_in_memory().unwrap();
        db.conn()
            .execute(
                "INSERT INTO entity_card
                    (id, name, description, created_at, updated_at, deleted, hits, rejects, project_tags)
                 VALUES
                    ('old', '通富微电', '甲', 10, 10, 0, 2, 0, '[\"投研\"]'),
                    ('new', '通富微电', '', 20, 20, 0, 5, 1, '[\"半导体\"]')",
                [],
            )
            .unwrap();
        db.conn()
            .execute(
                "INSERT INTO entity_alias (card_id, surface, kind, source, hits) VALUES
                    ('old', '通富', 'alias', 'manual', 1),
                    ('new', '通付微电', 'misrecognition', 'manual', 4)",
                [],
            )
            .unwrap();
        let kb = KbStore::open(db).unwrap();
        let cards = kb.list_cards(CardQuery::all()).unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].id, "old");
        assert_eq!(cards[0].description, "甲");
        assert!(cards[0].aliases.iter().any(|a| a.surface == "通富"));
        assert!(cards[0].aliases.iter().any(|a| a.surface == "通付微电"));
        assert!(cards[0].project_tags.iter().any(|t| t == "投研"));
        assert!(cards[0].project_tags.iter().any(|t| t == "半导体"));
        let (hits, rejects) = card_counters(kb.db(), "old").unwrap();
        assert_eq!((hits, rejects), (7, 1));
        let deleted: i64 = kb
            .db()
            .conn()
            .query_row(
                "SELECT deleted FROM entity_card WHERE id = 'new'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(deleted, 1);
        let index: String = kb
            .db()
            .conn()
            .query_row(
                "SELECT name FROM sqlite_master WHERE type = 'index' AND name = 'idx_entity_card_name_key'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(index, "idx_entity_card_name_key");
    }

    #[test]
    fn add_term_bumps_existing_instead_of_creating() {
        let kb = store();
        let mut card = EntityCard::new("", "通富微电");
        card.aliases
            .push(EntityAlias::new("通富", "alias", "manual"));
        let card = kb.upsert_card(card).unwrap();
        let again = kb.add_term("  通富微电 ", None).unwrap();
        assert_eq!(again.id, card.id);
        assert_eq!(kb.list_cards(CardQuery::all()).unwrap().len(), 1);
        assert_eq!(card_counters(kb.db(), &card.id).unwrap().0, 1);
        kb.add_term("通富", None).unwrap();
        assert_eq!(kb.list_cards(CardQuery::all()).unwrap().len(), 1);
        let alias_hits: i64 = kb
            .db()
            .conn()
            .query_row(
                "SELECT hits FROM entity_alias WHERE card_id = ?1 AND surface = '通富'",
                params![&card.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(alias_hits, 1);
        kb.add_term("PilotDeck", None).unwrap();
        assert_eq!(kb.list_cards(CardQuery::all()).unwrap().len(), 2);

        let same = kb
            .find_duplicate("通富微电", &["通富".into()], &[], Some(&card.id))
            .unwrap();
        assert!(same.is_none(), "editing a card must ignore itself");
    }

    #[test]
    fn editing_keeps_id_and_own_alias_is_not_a_conflict() {
        let kb = store();
        let mut card = EntityCard::new("tf-1", "通富微电");
        card.description = "半导体封测".into();
        card.project_tags = vec!["投研".into()];
        card.aliases
            .push(EntityAlias::new("通富", "alias", "manual"));
        card.aliases
            .push(EntityAlias::new("通付微电", "misrecognition", "manual"));
        let saved = kb.upsert_card(card).unwrap();
        assert_eq!(saved.id, "tf-1");

        let mut again = kb.get_card("tf-1").unwrap();
        again.description = "封测公司".into();
        let updated = kb.upsert_card(again).unwrap();
        assert_eq!(updated.id, "tf-1");
        assert_eq!(updated.description, "封测公司");
        assert!(updated
            .aliases
            .iter()
            .any(|a| a.surface == "通富" && a.kind == "alias"));
        assert!(updated
            .aliases
            .iter()
            .any(|a| a.surface == "通付微电" && a.kind == "misrecognition"));
        assert_eq!(kb.list_cards(CardQuery::all()).unwrap().len(), 1);
        assert!(kb
            .find_duplicate(
                "通富微电",
                &["通富".into()],
                &["通付微电".into()],
                Some("tf-1")
            )
            .unwrap()
            .is_none());

        kb.upsert_card(EntityCard::new("pd", "PilotDeck")).unwrap();
        let mut rename = kb.get_card("tf-1").unwrap();
        rename.name = "PilotDeck".into();
        let err = kb.upsert_card(rename).unwrap_err();
        assert!(matches!(
            err,
            KbError::DuplicateCard { existing_id, name } if existing_id == "pd" && name == "PilotDeck"
        ));
        assert_eq!(kb.get_card("tf-1").unwrap().name, "通富微电");
        assert_eq!(kb.list_cards(CardQuery::all()).unwrap().len(), 2);
    }
}
