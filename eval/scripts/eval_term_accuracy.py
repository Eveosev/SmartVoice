#!/usr/bin/env python3
"""Stub evaluator for term (entity) accuracy.

Reads a JSONL dataset. If a hypothesis field is present, scores canonical
entity coverage. Real audio / ASR / KB pipeline hooks land in M2.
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


def main() -> int:
    parser = argparse.ArgumentParser(description="SmartVoice term-accuracy stub")
    parser.add_argument(
        "--dataset",
        type=Path,
        default=ROOT / "datasets" / "term-accuracy" / "sample.jsonl",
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
            h, t = entity_hits(row.get("asr_hypothesis") or row.get("utterance") or "", row.get("entities"))
            hits += h
            total += t
            n += 1
            print(f"{row.get('id')}: {h}/{t}")

    acc = entity_accuracy(hits, total)
    print(f"examples={n} entity_accuracy={acc:.3f} ({hits}/{total})")
    print("note: stub scores the stored hypothesis, not a live ASR run")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
