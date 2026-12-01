//! Replay labelled raw ASR text through the production dictionary in memory.
//! Pass a cards CSV and a JSONL of cases. Each stdout line is a case result.

use std::collections::{BTreeMap, HashSet};
use std::error::Error;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::process::ExitCode;

use serde::Deserialize;
use serde_json::json;
use smartvoice_kb::{ContextSnapshot, KbStore, RetrievalPipeline, Transcript};
use smartvoice_storage::Database;

#[derive(Deserialize)]
struct Case {
    id: String,
    group: String,
    text: String,
    expected: String,
    language: Option<String>,
    expected_candidate: Option<String>,
    #[serde(default)]
    context: ContextSnapshot,
}

fn main() -> Result<ExitCode, Box<dyn Error>> {
    let paths: Vec<_> = std::env::args_os().skip(1).collect();
    let [cards_path, cases_path] = paths.as_slice() else {
        return Err("usage: replay_dictionary <cards.csv> <cases.jsonl>".into());
    };
    let store = KbStore::open(Database::open_in_memory()?)?;
    let report = store.import_csv(&fs::read_to_string(cards_path)?)?;
    if report.skipped > 0 || !report.errors.is_empty() {
        return Err(format!("dictionary import skipped rows: {:?}", report.errors).into());
    }
    let (cards, stats) = store.cards_and_stats()?;
    let pipeline = RetrievalPipeline::from_cards(cards, stats);
    let mut ids = HashSet::new();
    let mut scores = BTreeMap::new();
    for (i, line) in BufReader::new(File::open(cases_path)?).lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let case: Case =
            serde_json::from_str(&line).map_err(|err| format!("line {}: {err}", i + 1))?;
        if case.id.trim().is_empty() || case.group.trim().is_empty() || !ids.insert(case.id.clone())
        {
            return Err(format!("line {}: need a unique id and a group", i + 1).into());
        }
        let input = Transcript {
            text: case.text,
            detected_language: case.language,
            ..Transcript::default()
        };
        let outcome = pipeline.retrieve(&input, &case.context);
        let actual = outcome.rewritten_preview;
        let candidates: Vec<_> = outcome.inject_cards.iter().map(|c| &c.name).collect();
        let pass = actual == case.expected && case.expected_candidate.as_ref().is_none_or(|name| candidates.contains(&name));
        let (correct, total) = scores.entry(case.group.clone()).or_insert((0usize, 0usize));
        *correct += usize::from(pass);
        *total += 1;
        println!(
            "{}",
            json!({
                "id": case.id, "group": case.group, "pass": pass, "text": input.text,
                "expected": case.expected, "actual": actual, "candidates": candidates
            })
        );
    }
    if ids.is_empty() {
        return Err("no replay cases".into());
    }
    let passed = scores.values().all(|(correct, total)| correct == total);
    for (group, (correct, total)) in scores {
        eprintln!("{group}: {correct}/{total} exact");
    }
    Ok(if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
