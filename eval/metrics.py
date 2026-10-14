"""WER / CER / entity-accuracy helpers (stdlib only).

Used by the eval runners. Not used by the desktop app build.
"""

from __future__ import annotations

import re
import unicodedata
from typing import Iterable

_PUNCT_RE = re.compile(
    r"[\s\u3000]+|[!\"#$%&'()*+,\-./:;<=>?@\[\\\]^_`{|}~，。！？；：、“”‘’（）【】《》…—·]"
)


def normalize_text(text: str) -> str:
    text = unicodedata.normalize("NFKC", text or "")
    text = text.casefold()
    text = _PUNCT_RE.sub(" ", text)
    return " ".join(text.split())


def tokenize_words(text: str) -> list[str]:
    """Whitespace words plus one token per CJK character."""
    text = normalize_text(text)
    tokens: list[str] = []
    buf: list[str] = []

    def flush() -> None:
        if buf:
            tokens.append("".join(buf))
            buf.clear()

    for ch in text:
        if "\u4e00" <= ch <= "\u9fff":
            flush()
            tokens.append(ch)
        elif ch.isspace():
            flush()
        else:
            buf.append(ch)
    flush()
    return tokens


def tokenize_chars(text: str) -> list[str]:
    return list(normalize_text(text).replace(" ", ""))


def levenshtein(a: list[str], b: list[str]) -> int:
    if a == b:
        return 0
    if not a:
        return len(b)
    if not b:
        return len(a)
    prev = list(range(len(b) + 1))
    for i, ca in enumerate(a, 1):
        cur = [i]
        for j, cb in enumerate(b, 1):
            ins = cur[j - 1] + 1
            delete = prev[j] + 1
            sub = prev[j - 1] + (ca != cb)
            cur.append(min(ins, delete, sub))
        prev = cur
    return prev[-1]


def error_rate(ref: list[str], hyp: list[str]) -> float:
    if not ref:
        return 0.0 if not hyp else 1.0
    return levenshtein(ref, hyp) / len(ref)


def wer(reference: str, hypothesis: str) -> float:
    return error_rate(tokenize_words(reference), tokenize_words(hypothesis))


def cer(reference: str, hypothesis: str) -> float:
    return error_rate(tokenize_chars(reference), tokenize_chars(hypothesis))


def entity_names(entities: Iterable[dict] | None) -> list[str]:
    names: list[str] = []
    for ent in entities or []:
        name = (ent or {}).get("name")
        if name:
            names.append(name)
    return names


def entity_hits(hypothesis: str, entities: Iterable[dict] | None) -> tuple[int, int]:
    """Canonical-name substring hits (KB Entity Accuracy)."""
    expected = entity_names(entities)
    hyp = hypothesis or ""
    hits = sum(1 for name in expected if name and name in hyp)
    return hits, len(expected)


def entity_accuracy(hits: int, total: int) -> float:
    return 1.0 if total == 0 else hits / total
