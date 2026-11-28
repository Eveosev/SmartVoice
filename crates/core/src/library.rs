//! Single-file portable library (`.svlib`) export and import.
//!
//! Bundles non-secret settings, KB entity cards, and optional dictation history
//! into a versioned JSON document for backup and cross-device migration.

use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};
use smartvoice_kb::{CardQuery, EntityAlias, EntityCard, KbStore};
use smartvoice_storage::{AppSettings, HistoryRecord};

use crate::{now_secs, CoreError, Engine, APP_VERSION};

pub const LIBRARY_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportStrategy {
    Merge,
    Replace,
}

impl ImportStrategy {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "replace" => Self::Replace,
            _ => Self::Merge,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryBundle {
    pub format_version: u32,
    pub app_version: String,
    pub exported_at: i64,
    #[serde(default)]
    pub includes_history: bool,
    pub settings: AppSettings,
    #[serde(default)]
    pub cards: Vec<EntityCard>,
    #[serde(default)]
    pub history: Vec<HistoryRecord>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryImportReport {
    pub settings_updated: bool,
    pub cards_inserted: usize,
    pub cards_updated: usize,
    pub cards_skipped: usize,
    pub history_inserted: usize,
    pub history_skipped: usize,
    #[serde(default)]
    pub warnings: Vec<String>,
}

fn sanitize_settings_for_export(mut settings: AppSettings) -> AppSettings {
    settings.asr_api_key = None;
    settings.llm_api_key = None;
    settings.asr_has_key = false;
    settings.llm_has_key = false;
    // Local paths are machine-specific; leave None so target keeps its own default/dir.
    settings.models_dir = None;
    settings
}

fn cards_equivalent(a: &EntityCard, b: &EntityCard) -> bool {
    a.name == b.name
        && a.aliases == b.aliases
        && a.description == b.description
        && a.project_tags == b.project_tags
        && a.lang == b.lang
        && a.links == b.links
        && a.privacy_scope == b.privacy_scope
}

fn merge_string_lists(existing: &[String], incoming: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(existing.len() + incoming.len());
    for item in existing.iter().chain(incoming.iter()) {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn merge_aliases(existing: &[EntityAlias], incoming: &[EntityAlias]) -> Vec<EntityAlias> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(existing.len() + incoming.len());
    for alias in existing.iter().chain(incoming.iter()) {
        let trimmed = alias.surface.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = (trimmed.to_ascii_lowercase(), alias.kind.clone());
        if seen.insert(key) {
            out.push(alias.clone());
        }
    }
    out
}

impl Engine {
    /// Export settings (without secrets), KB entity cards, and optional history
    /// as a single versioned `.svlib` JSON document.
    pub fn export_library(&self, include_history: bool) -> Result<String, CoreError> {
        let settings = sanitize_settings_for_export(self.settings_view());
        let cards = self.kb.list_cards(CardQuery {
            search: None,
            project_id: None,
            include_deleted: false,
            limit: 100_000,
        })?;
        let history = if include_history {
            self.kb
                .db()
                .list_history(100_000)?
                .into_iter()
                .map(|mut rec| {
                    // Local wav paths are not portable across devices.
                    rec.audio_path = None;
                    rec
                })
                .collect()
        } else {
            Vec::new()
        };

        let bundle = LibraryBundle {
            format_version: LIBRARY_FORMAT_VERSION,
            app_version: APP_VERSION.to_string(),
            exported_at: now_secs(),
            includes_history: include_history,
            settings,
            cards,
            history,
        };
        serde_json::to_string_pretty(&bundle)
            .map_err(|err| CoreError::Message(format!("序列化导出文件失败：{err}")))
    }

    /// Import a `.svlib` JSON bundle using either `Merge` (idempotent) or `Replace`.
    /// Local keychain API keys are never overwritten by imported bundles.
    pub fn import_library(
        &mut self,
        raw: &str,
        strategy: ImportStrategy,
    ) -> Result<LibraryImportReport, CoreError> {
        let bundle: LibraryBundle = serde_json::from_str(raw)
            .map_err(|err| CoreError::Message(format!("无法解析 .svlib 文件：{err}")))?;
        if bundle.format_version == 0 || bundle.format_version > LIBRARY_FORMAT_VERSION {
            return Err(CoreError::Message(format!(
                "不支持的 .svlib 格式版本：v{}（当前支持最高 v{}）",
                bundle.format_version, LIBRARY_FORMAT_VERSION
            )));
        }

        let LibraryBundle {
            settings,
            cards,
            includes_history,
            history,
            ..
        } = bundle;
        let history = (includes_history || !history.is_empty()).then_some(history);
        let mut report = self
            .kb
            .edit_atomically(|kb| import_library_rows(kb, cards, history, strategy))?;
        self.refresh_cards_snap();

        // Settings live outside SQLite. Apply them only after the data commit.
        let mut next_settings = settings;
        next_settings.asr_api_key = None;
        next_settings.llm_api_key = None;
        if next_settings.models_dir.is_none() {
            next_settings.models_dir = self.settings.models_dir.clone();
        }
        match self.save_settings(next_settings) {
            Ok(()) => report.settings_updated = true,
            Err(err) => {
                report.warnings.push(format!("设置未能完全应用：{err}"));
            }
        }

        Ok(report)
    }
}

fn import_library_rows(
    kb: &KbStore,
    cards: Vec<EntityCard>,
    history: Option<Vec<HistoryRecord>>,
    strategy: ImportStrategy,
) -> Result<LibraryImportReport, CoreError> {
    let mut report = LibraryImportReport::default();
    let existing_cards = kb.list_cards(CardQuery {
        search: None,
        project_id: None,
        include_deleted: false,
        limit: u32::MAX,
    })?;

    match strategy {
        ImportStrategy::Replace => {
            for card in existing_cards {
                kb.delete_card(&card.id)?;
            }
            for card in cards {
                if card.name.trim().is_empty() {
                    report.cards_skipped += 1;
                    continue;
                }
                kb.upsert_card(card)?;
                report.cards_inserted += 1;
            }
        }
        ImportStrategy::Merge => {
            let mut by_id: HashMap<String, EntityCard> = HashMap::new();
            let mut by_name: HashMap<String, EntityCard> = HashMap::new();
            for card in existing_cards {
                by_id.insert(card.id.clone(), card.clone());
                by_name.insert(card.name.trim().to_ascii_lowercase(), card);
            }

            for incoming in cards {
                let norm_name = incoming.name.trim().to_ascii_lowercase();
                if norm_name.is_empty() {
                    report.cards_skipped += 1;
                    continue;
                }

                let existing = by_id
                    .get(&incoming.id)
                    .or_else(|| by_name.get(&norm_name))
                    .cloned();

                match existing {
                    None => {
                        let saved = kb.upsert_card(incoming)?;
                        by_id.insert(saved.id.clone(), saved.clone());
                        by_name.insert(norm_name, saved);
                        report.cards_inserted += 1;
                    }
                    Some(mut current) => {
                        if cards_equivalent(&current, &incoming) {
                            report.cards_skipped += 1;
                            continue;
                        }
                        current.aliases = merge_aliases(&current.aliases, &incoming.aliases);
                        current.project_tags =
                            merge_string_lists(&current.project_tags, &incoming.project_tags);
                        current.links = merge_string_lists(&current.links, &incoming.links);
                        if current.description.trim().is_empty()
                            && !incoming.description.trim().is_empty()
                        {
                            current.description = incoming.description;
                        }
                        if current.lang.is_none() {
                            current.lang = incoming.lang;
                        }
                        let saved = kb.upsert_card(current)?;
                        by_id.insert(saved.id.clone(), saved.clone());
                        by_name.insert(norm_name, saved);
                        report.cards_updated += 1;
                    }
                }
            }
        }
    }

    if let Some(history) = history {
        if strategy == ImportStrategy::Replace {
            kb.db().clear_history()?;
        }
        for mut rec in history {
            rec.audio_path = None;
            if kb.db().insert_history_if_absent(&rec)? {
                report.history_inserted += 1;
            } else {
                report.history_skipped += 1;
            }
        }
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests_support::test_engine;
    use smartvoice_kb::{EntityAlias, EntityCard};

    fn sample_history(id: &str, text: &str) -> HistoryRecord {
        HistoryRecord {
            id: id.into(),
            mode: "voice_transcript".into(),
            transcript: text.into(),
            refined_text: text.into(),
            duration_ms: 1200,
            audio_path: Some("/tmp/local-only.wav".into()),
            model: Some("whisper-small".into()),
            created_at: 1_700_000_000,
        }
    }

    #[test]
    fn export_strips_secrets_and_roundtrips_into_fresh_engine() {
        let mut src = test_engine();
        let mut s = src.settings.clone();
        s.recording_sound = "kalimba".into();
        s.mute_output_while_recording = true;
        s.vad_engine = "silero".into();
        s.vad_threshold = 0.65;
        s.omni_idle_unload_secs = 600;
        s.asr_api_key = Some("sk-super-secret-asr".into());
        s.llm_api_key = Some("sk-super-secret-llm".into());
        src.save_settings(s).unwrap();

        let mut card = EntityCard::new("card-sv", "SmartVoice");
        card.aliases = vec![EntityAlias::new("SV", "alias", "manual")];
        card.description = "本地语音输入法".into();
        src.upsert_card(card).unwrap();
        src.kb
            .db()
            .insert_history(&sample_history("h-1", "你好 SmartVoice"))
            .unwrap();

        let raw = src.export_library(true).unwrap();
        assert!(!raw.contains("sk-super-secret-asr"));
        assert!(!raw.contains("sk-super-secret-llm"));
        assert!(!raw.contains("/tmp/local-only.wav"));
        assert!(raw.contains("\"recording_sound\": \"kalimba\""));

        let mut dst = test_engine();
        let report = dst.import_library(&raw, ImportStrategy::Merge).unwrap();
        assert!(report.settings_updated);
        assert_eq!(report.cards_inserted, 1);
        assert_eq!(report.history_inserted, 1);
        assert_eq!(dst.settings.recording_sound, "kalimba");
        assert!(dst.settings.mute_output_while_recording);
        assert_eq!(dst.settings.vad_engine, "silero");
        assert!((dst.settings.vad_threshold - 0.65).abs() < 1e-4);
        assert_eq!(dst.settings.omni_idle_unload_secs, 600);

        // Second merge is idempotent
        let report2 = dst.import_library(&raw, ImportStrategy::Merge).unwrap();
        assert_eq!(report2.cards_inserted, 0);
        assert_eq!(report2.cards_updated, 0);
        assert_eq!(report2.cards_skipped, 1);
        assert_eq!(report2.history_inserted, 0);
        assert_eq!(report2.history_skipped, 1);
    }

    #[test]
    fn replace_strategy_clears_old_cards_and_history() {
        let mut src = test_engine();
        src.upsert_card(EntityCard::new("card-new", "NewCard"))
            .unwrap();
        src.kb
            .db()
            .insert_history(&sample_history("h-new", "新记录"))
            .unwrap();
        let raw = src.export_library(true).unwrap();

        let mut dst = test_engine();
        dst.upsert_card(EntityCard::new("card-old", "OldCard"))
            .unwrap();
        dst.kb
            .db()
            .insert_history(&sample_history("h-old", "旧记录"))
            .unwrap();

        let report = dst.import_library(&raw, ImportStrategy::Replace).unwrap();
        assert_eq!(report.cards_inserted, 1);
        assert_eq!(report.history_inserted, 1);

        let cards = dst
            .list_cards(CardQuery {
                search: None,
                project_id: None,
                include_deleted: false,
                limit: 100,
            })
            .unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].name, "NewCard");

        let history = dst.list_history(100).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].id, "h-new");
    }

    #[test]
    fn failed_import_restores_dictionary_history_and_settings() {
        for strategy in [ImportStrategy::Replace, ImportStrategy::Merge] {
            let mut engine = test_engine();
            engine
                .upsert_card(EntityCard::new("original", "Original"))
                .unwrap();
            engine
                .kb
                .db()
                .insert_history(&sample_history("h-old", "original"))
                .unwrap();

            let mut bundle: LibraryBundle =
                serde_json::from_str(&engine.export_library(true).unwrap()).unwrap();
            let original_sound = engine.settings.recording_sound.clone();
            bundle.settings.recording_sound = "wood".into();
            bundle.cards = vec![EntityCard::new("first", "NewTerm")];
            bundle.history = vec![sample_history("h-new", "new")];

            // Fail late, after the dictionary writes and (for Replace) history deletion.
            engine
                .kb
                .db()
                .conn()
                .execute_batch(
                    "CREATE TRIGGER fail_import BEFORE INSERT ON history
                 BEGIN SELECT RAISE(ABORT, 'simulated write failure'); END;",
                )
                .unwrap();
            assert!(engine
                .import_library(&serde_json::to_string(&bundle).unwrap(), strategy)
                .is_err());
            assert_eq!(engine.settings.recording_sound, original_sound);
            assert_eq!(engine.list_history(10).unwrap()[0].id, "h-old");
            assert!(engine.kb.get_card("original").is_ok());
            assert!(engine.kb.get_card("first").is_err());
            assert_eq!(engine.cards_handle().read().unwrap()[0].id, "original");

            engine
                .kb
                .db()
                .conn()
                .execute_batch("DROP TRIGGER fail_import")
                .unwrap();
            let report = engine
                .import_library(&serde_json::to_string(&bundle).unwrap(), strategy)
                .unwrap();
            assert_eq!(report.cards_inserted, 1);
            assert_eq!(report.history_inserted, 1);
        }
    }

    #[test]
    fn duplicate_card_in_replace_rolls_back() {
        let mut engine = test_engine();
        engine
            .upsert_card(EntityCard::new("original", "Original"))
            .unwrap();
        let mut bundle: LibraryBundle =
            serde_json::from_str(&engine.export_library(false).unwrap()).unwrap();
        bundle.cards = vec![
            EntityCard::new("a", "SharedTerm"),
            EntityCard::new("b", "SharedTerm"),
        ];
        assert!(engine
            .import_library(
                &serde_json::to_string(&bundle).unwrap(),
                ImportStrategy::Replace
            )
            .is_err());
        let cards = engine.list_cards(CardQuery::all()).unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].id, "original");
    }

    #[test]
    fn rejects_unsupported_version_and_bad_json() {
        let mut dst = test_engine();
        assert!(dst
            .import_library("not-json", ImportStrategy::Merge)
            .is_err());

        let future = serde_json::json!({
            "format_version": 99,
            "app_version": "9.9.9",
            "exported_at": 1,
            "settings": AppSettings::default(),
            "cards": [],
            "history": []
        })
        .to_string();
        let err = dst
            .import_library(&future, ImportStrategy::Merge)
            .unwrap_err()
            .to_string();
        assert!(err.contains("不支持的 .svlib 格式版本"));
    }
}
