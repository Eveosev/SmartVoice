#!/usr/bin/env python3
"""Entity accuracy for the M2 dictionary fixtures.

The Rust matcher is the implementation under test:

    cargo test -p smartvoice-kb --test entity_eval -- --nocapture

This script scores a JSONL file of rows that already contain `hypothesis`
(the text after local rewrite). `--self-test` checks the metric without Rust.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from metrics import entity_accuracy, entity_hits  # noqa: E402


def score_rows(rows: list[dict]) -> tuple[int, int, int]:
    hits = 0
    total = 0
    n = 0
    for row in rows:
        if row.get("expect_rewrite") is False:
            continue
        hypothesis = row.get("hypothesis")
        if hypothesis is None:
            hypothesis = row.get("text") or ""
        h, t = entity_hits(hypothesis, row.get("entities"))
        hits += h
        total += t
        n += 1
        print(f"{row.get('id')}: {h}/{t}")
    return n, hits, total


def main() -> int:
    parser = argparse.ArgumentParser(description="SmartVoice KB entity accuracy")
    parser.add_argument(
        "--dataset",
        type=Path,
        default=ROOT / "fixtures" / "kb" / "sentences.jsonl",
    )
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()

    if args.self_test:
        sample = [
            {"id": "hit", "hypothesis": "明天和通富微电开会", "entities": [{"name": "通富微电"}]},
            {"id": "miss", "hypothesis": "明天和通付微电开会", "entities": [{"name": "通富微电"}]},
            {"id": "skip", "hypothesis": "联系通付伟电", "entities": [{"name": "通富微电"}], "expect_rewrite": False},
        ]
        n, hits, total = score_rows(sample)
        acc = entity_accuracy(hits, total)
        print(f"examples={n} entity_accuracy={acc:.3f} ({hits}/{total})")
        if n != 2 or hits != 1 or total != 2 or abs(acc - 0.5) > 1e-9:
            print("self-test failed", file=sys.stderr)
            return 1
        print("self-test ok")
        return 0

    rows = []
    with args.dataset.open(encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if line:
                rows.append(json.loads(line))
    n, hits, total = score_rows(rows)
    acc = entity_accuracy(hits, total)
    print(f"examples={n} entity_accuracy={acc:.3f} ({hits}/{total})")
    print("note: without hypothesis fields this scores the raw text; run the Rust entity_eval test for matcher output")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
