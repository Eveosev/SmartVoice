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

#[test]
fn shape_matches_respect_evidence_boundaries_and_original_offsets() {
    use smartvoice_kb::{EntityCard, MatchKind};
    let mut compound = EntityCard::new("map", "AmberAtlas");
    compound.project_tags.push("Voyager".into());
    let pipe = RetrievalPipeline::from_cards(
        vec![compound, EntityCard::new("api", "RPCGate")],
        Default::default(),
    );
    for (raw, expected) in [
        (
            "Voyager 里打开 amber   atlas！",
            "Voyager 里打开 AmberAtlas！",
        ),
        ("preVoyager 里有 amber atlas", "preVoyager 里有 amber atlas"),
        ("an amber atlas", "an amber atlas"),
        ("运行 R P C Gate", "运行 RPCGate"),
        ("运行 amberatlas后退出", "运行 AmberAtlas后退出"),
        ("完整 ＲＰＣＧＡＴＥ！", "完整 RPCGate！"),
        (
            "preamberatlassuffix rpcgate_2",
            "preamberatlassuffix rpcgate_2",
        ),
        ("R P.C Gate", "R P.C Gate"),
    ] {
        let out = pipe.retrieve(
            &Transcript {
                text: raw.into(),
                ..Default::default()
            },
            &ContextSnapshot::default(),
        );
        assert_eq!(out.rewritten_preview, expected, "{raw}");
    }
    let ordinary = pipe.retrieve(
        &Transcript {
            text: "an amber atlas".into(),
            ..Default::default()
        },
        &ContextSnapshot::default(),
    );
    assert!(ordinary
        .hits
        .iter()
        .any(|h| h.match_kind == MatchKind::WordShape));
    assert_eq!(ordinary.inject_cards[0].name, "AmberAtlas");
}

#[test]
fn cantonese_homophones_are_candidates_and_use_the_selected_language() {
    use smartvoice_kb::{EntityCard, MatchKind};
    let pipe =
        RetrievalPipeline::from_cards(vec![EntityCard::new("verse", "詩詞")], Default::default());
    for (language, should_find) in [("yue-Hant-HK", true), ("zh", false), ("ja", false)] {
        let out = pipe.retrieve(
            &Transcript {
                text: "司池".into(),
                detected_language: Some(language.into()),
                ..Default::default()
            },
            &Default::default(),
        );
        assert_eq!(
            out.hits
                .iter()
                .any(|h| h.match_kind == MatchKind::Cantonese),
            should_find
        );
        assert_eq!(out.rewritten_preview, "司池");
    }
}
