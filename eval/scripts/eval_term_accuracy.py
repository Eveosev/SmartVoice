#!/usr/bin/env python3
"""Stub evaluator for term (entity) accuracy.

Reads a JSONL dataset. If a hypothesis field is present, scores canonical
entity coverage. Real audio / ASR / KB pipeline hooks land in M2.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path


def score_example(row: dict) -> tuple[int, int]:
    entities = row.get("entities") or []
    expected = [e["name"] for e in entities if e.get("name")]
    hypothesis = row.get("asr_hypothesis") or row.get("utterance") or ""
    hit = sum(1 for name in expected if name in hypothesis)
    return hit, len(expected)


def main() -> int:
    parser = argparse.ArgumentParser(description="SmartVoice term-accuracy stub")
    parser.add_argument(
        "--dataset",
        type=Path,
        default=Path(__file__).resolve().parents[1]
        / "datasets"
        / "term-accuracy"
        / "sample.jsonl",
    )
    args = parser.parse_args()

    hits = 0
    total = 0
    n = 0
    with args.dataset.open(encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if not line:
                continue
            row = json.loads(line)
            h, t = score_example(row)
            hits += h
            total += t
            n += 1
            print(f"{row.get('id')}: {h}/{t}")

    acc = (hits / total) if total else 1.0
    print(f"examples={n} entity_accuracy={acc:.3f} ({hits}/{total})")
    print("note: stub scores the stored hypothesis, not a live ASR run")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
