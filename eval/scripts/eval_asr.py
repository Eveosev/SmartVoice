#!/usr/bin/env python3
"""Score SmartVoice ASR output: WER, CER, and entity term accuracy.

Reads a manifest / term-accuracy JSONL (ground-truth `utterance` + `entities`)
and optional hypotheses (`asr_hypothesis` on the same rows, or a separate
JSONL of `{id, text}`). Does not call TTS or a live model unless you pass
`--asr-command`.

    python3 eval/scripts/eval_asr.py --self-test
    python3 eval/scripts/eval_asr.py --manifest eval/datasets/term-accuracy/sample.jsonl
    python3 eval/scripts/eval_asr.py \\
      --manifest eval/generated/manifest.jsonl \\
      --hypotheses eval/generated/hypotheses.jsonl
"""

from __future__ import annotations

import argparse
import json
import shlex
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from metrics import cer, entity_accuracy, entity_hits, wer  # noqa: E402


def _load_jsonl(path: Path) -> list[dict]:
    rows: list[dict] = []
    with path.open(encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if not line:
                continue
            rows.append(json.loads(line))
    return rows


def _hyp_map(path: Path | None) -> dict[str, str]:
    if path is None:
        return {}
    out: dict[str, str] = {}
    for row in _load_jsonl(path):
        key = row.get("id") or row.get("utterance_id")
        text = row.get("text") or row.get("transcript") or row.get("asr_hypothesis")
        if key and text is not None:
            out[str(key)] = text
    return out


def _reference(row: dict) -> str:
    return row.get("utterance") or row.get("text") or ""


def _hypothesis(row: dict, hyps: dict[str, str]) -> str:
    for key in (row.get("id"), row.get("utterance_id")):
        if key and key in hyps:
            return hyps[key]
    return row.get("asr_hypothesis") or row.get("hypothesis") or ""


def _run_asr_command(template: str, wav: Path) -> str:
    cmd = shlex.split(template.format(audio=str(wav), wav=str(wav)))
    proc = subprocess.run(cmd, check=True, capture_output=True, text=True)
    return proc.stdout.strip()


def score_rows(
    rows: list[dict],
    hyps: dict[str, str],
    asr_command: str | None,
    manifest_dir: Path,
) -> list[dict]:
    scored: list[dict] = []
    for row in rows:
        ref = _reference(row)
        hyp = _hypothesis(row, hyps)
        if asr_command and row.get("audio") and not hyp:
            wav = Path(row["audio"])
            if not wav.is_absolute():
                wav = manifest_dir / wav
            hyp = _run_asr_command(asr_command, wav)
        hits, total = entity_hits(hyp, row.get("entities"))
        scored.append(
            {
                "id": row.get("id"),
                "wer": wer(ref, hyp),
                "cer": cer(ref, hyp),
                "entity_hits": hits,
                "entity_total": total,
                "reference": ref,
                "hypothesis": hyp,
            }
        )
    return scored


def summarize(scored: list[dict]) -> dict:
    n = len(scored)
    eh = sum(r["entity_hits"] for r in scored)
    et = sum(r["entity_total"] for r in scored)
    return {
        "examples": n,
        "wer": (sum(r["wer"] for r in scored) / n) if n else 0.0,
        "cer": (sum(r["cer"] for r in scored) / n) if n else 0.0,
        "entity_accuracy": entity_accuracy(eh, et),
        "entity_hits": eh,
        "entity_total": et,
    }


def self_test() -> int:
    assert abs(wer("a b c", "a b c") - 0.0) < 1e-9
    assert abs(wer("a b c", "a x c") - 1 / 3) < 1e-9
    assert abs(cer("abc", "abc") - 0.0) < 1e-9
    assert abs(cer("abc", "axc") - 1 / 3) < 1e-9
    # CJK: one substitution (富→付) among the character tokens of the sentence.
    assert cer("通富微电", "通付微电") == 0.25
    hits, total = entity_hits("请把通付微电同步到 pilot deck", [{"name": "通富微电"}, {"name": "PilotDeck"}])
    assert (hits, total) == (0, 2)
    hits, total = entity_hits("请把通富微电同步到 PilotDeck", [{"name": "通富微电"}, {"name": "PilotDeck"}])
    assert (hits, total) == (2, 2)
    print("eval_asr self-test: ok")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="WER/CER + entity accuracy for SmartVoice ASR")
    parser.add_argument(
        "--manifest",
        type=Path,
        default=ROOT / "datasets" / "term-accuracy" / "sample.jsonl",
    )
    parser.add_argument("--hypotheses", type=Path, default=None)
    parser.add_argument(
        "--asr-command",
        default=None,
        help="Optional command template; `{audio}` is replaced with the wav path.",
    )
    parser.add_argument("--json-out", type=Path, default=None)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()

    if args.self_test:
        return self_test()

    rows = _load_jsonl(args.manifest)
    hyps = _hyp_map(args.hypotheses)
    scored = score_rows(rows, hyps, args.asr_command, args.manifest.parent)
    summary = summarize(scored)
    for row in scored:
        print(
            f"{row['id']}: wer={row['wer']:.3f} cer={row['cer']:.3f} "
            f"entities={row['entity_hits']}/{row['entity_total']}"
        )
    print(
        f"examples={summary['examples']} wer={summary['wer']:.3f} "
        f"cer={summary['cer']:.3f} entity_accuracy={summary['entity_accuracy']:.3f} "
        f"({summary['entity_hits']}/{summary['entity_total']})"
    )
    print("note: stub scores stored/provided hypotheses unless --asr-command is set")
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(
            json.dumps({"summary": summary, "examples": scored}, ensure_ascii=False, indent=2)
            + "\n",
            encoding="utf-8",
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
