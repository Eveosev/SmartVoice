//! Offline entity accuracy on `eval/fixtures/kb`.

use smartvoice_kb::{
    CardQuery, ContextSnapshot, KbStore, RetrievalPipeline, Transcript, LEARN_THRESHOLD,
};
use smartvoice_storage::Database;

const CSV: &str = include_str!("../../../eval/fixtures/kb/cards.csv");
const SENTENCES: &str = include_str!("../../../eval/fixtures/kb/sentences.jsonl");

#[test]
fn fixture_entity_accuracy() {
    let kb = KbStore::open(Database::open_in_memory().unwrap()).unwrap();
    let report = kb.import_csv(CSV).unwrap();
    assert_eq!(report.inserted, 2, "{:?}", report.errors);
    let (cards, stats) = kb.cards_and_stats().unwrap();
    let pipeline = RetrievalPipeline::from_cards(cards, stats);

    let mut hits = 0usize;
    let mut total = 0usize;
    for line in SENTENCES.lines().filter(|l| !l.trim().is_empty()) {
        let row: serde_json::Value = serde_json::from_str(line).unwrap();
        let id = row["id"].as_str().unwrap();
        let text = row["text"].as_str().unwrap();
        let ctx = ContextSnapshot {
            project_id: row
                .get("project_id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            ..ContextSnapshot::default()
        };
        let out = pipeline.retrieve(
            &Transcript {
                text: text.to_string(),
                ..Transcript::default()
            },
            &ctx,
        );
        let expect_rewrite = row
            .get("expect_rewrite")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        if !expect_rewrite {
            assert_eq!(out.rewritten_preview, text, "{id} should not be rewritten");
            assert!(
                out.inject_cards.iter().any(|c| c.name == "通富微电"),
                "{id} mid-tier card should be injectable"
            );
            continue;
        }
        let entities = row["entities"].as_array().cloned().unwrap_or_default();
        for ent in entities {
            let name = ent["name"].as_str().unwrap();
            total += 1;
            if out.rewritten_preview.contains(name) {
                hits += 1;
            } else {
                eprintln!("miss {id}: expected {name} in {}", out.rewritten_preview);
            }
        }
        println!("{id}: {}", out.rewritten_preview);
    }
    let acc = if total == 0 {
        1.0
    } else {
        hits as f64 / total as f64
    };
    println!("entity_accuracy={acc:.3} ({hits}/{total})");
    assert_eq!(hits, total, "entity accuracy {hits}/{total}");
    assert_eq!(LEARN_THRESHOLD, 2);
    let _ = CardQuery::all();
}
