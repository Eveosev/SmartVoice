#!/usr/bin/env python3
"""Generate 16 kHz mono eval WAVs from a terms/sentences spec via VoxCPM2.

Optional GPU-box tool. Not imported by the app and not run in CI (except
`--self-test` / `--dry-run`, which need only the stdlib).

Backends:
  local   — `voxcpm.VoxCPM.from_pretrained` on this machine
  openai  — OpenAI-compatible `/v1/audio/speech` (vLLM-Omni / Nano-vLLM)
  dry-run — expand the spec and write a manifest without calling a model
"""

from __future__ import annotations

import argparse
import base64
import io
import json
import os
import random
import struct
import sys
import urllib.error
import urllib.request
import wave
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any

TARGET_RATE = 16_000
DEFAULT_MODEL = "openbmb/VoxCPM2"


@dataclass
class Voice:
    id: str
    design: str | None = None
    reference_wav: str | None = None
    prompt_wav: str | None = None
    prompt_text: str | None = None


@dataclass
class Variant:
    id: str
    style: str | None = None
    speed: float | None = None
    noise: str | None = None
    snr_db: float | None = None


@dataclass
class Job:
    id: str
    utterance_id: str
    text: str
    language: str
    entities: list[dict]
    voice: Voice
    variant: Variant
    cfg_value: float = 2.0
    inference_timesteps: int = 10
    normalize: bool = True
    notes: str | None = None


def _load_yaml(path: Path) -> Any:
    try:
        import yaml  # type: ignore
    except ImportError as exc:
        raise SystemExit(
            f"{path}: PyYAML is required for YAML specs. "
            "pip install pyyaml  — or pass sample_spec.json"
        ) from exc
    return yaml.safe_load(path.read_text(encoding="utf-8"))


def load_spec(path: Path) -> dict:
    suffix = path.suffix.lower()
    text = path.read_text(encoding="utf-8")
    if suffix in {".yaml", ".yml"}:
        data = _load_yaml(path)
    elif suffix == ".jsonl":
        rows = [json.loads(line) for line in text.splitlines() if line.strip()]
        data = {"utterances": rows}
    else:
        data = json.loads(text)
    if not isinstance(data, dict) or "utterances" not in data:
        raise SystemExit(f"{path}: expected an object with an 'utterances' array")
    return data


def _as_voice(raw: Any, voices: dict[str, Voice]) -> Voice:
    if isinstance(raw, str):
        if raw not in voices:
            raise SystemExit(f"unknown voice id {raw!r}")
        return voices[raw]
    if isinstance(raw, dict):
        vid = str(raw.get("id") or "voice")
        if vid in voices and len(raw) == 1:
            return voices[vid]
        base = voices.get(vid)
        return Voice(
            id=vid,
            design=raw.get("design", base.design if base else None),
            reference_wav=raw.get("reference_wav", base.reference_wav if base else None),
            prompt_wav=raw.get("prompt_wav", base.prompt_wav if base else None),
            prompt_text=raw.get("prompt_text", base.prompt_text if base else None),
        )
    raise SystemExit(f"invalid voice entry: {raw!r}")


def _as_variant(raw: Any, variants: dict[str, Variant]) -> Variant:
    if isinstance(raw, str):
        if raw not in variants:
            raise SystemExit(f"unknown variant id {raw!r}")
        return variants[raw]
    if isinstance(raw, dict):
        vid = str(raw.get("id") or "variant")
        if vid in variants and len(raw) == 1:
            return variants[vid]
        base = variants.get(vid)
        return Variant(
            id=vid,
            style=raw.get("style", base.style if base else None),
            speed=raw.get("speed", base.speed if base else None),
            noise=raw.get("noise", base.noise if base else None),
            snr_db=raw.get("snr_db", base.snr_db if base else None),
        )
    raise SystemExit(f"invalid variant entry: {raw!r}")


def expand_spec(spec: dict) -> list[Job]:
    defaults = spec.get("defaults") or {}
    voices = {
        v["id"]: Voice(
            id=v["id"],
            design=v.get("design"),
            reference_wav=v.get("reference_wav"),
            prompt_wav=v.get("prompt_wav"),
            prompt_text=v.get("prompt_text"),
        )
        for v in defaults.get("voices") or []
    }
    variants = {
        v["id"]: Variant(
            id=v["id"],
            style=v.get("style"),
            speed=v.get("speed"),
            noise=v.get("noise"),
            snr_db=v.get("snr_db"),
        )
        for v in defaults.get("variants") or []
    }
    if not variants:
        variants = {"clean": Variant(id="clean")}

    jobs: list[Job] = []
    for utt in spec.get("utterances") or []:
        uid = str(utt.get("id") or utt.get("utterance_id") or f"utt{len(jobs)}")
        text = utt.get("text") or utt.get("utterance")
        if not text:
            raise SystemExit(f"utterance {uid} missing text")
        language = utt.get("language") or defaults.get("language") or "zh-en"
        entities = list(utt.get("entities") or [])
        voice_sel = utt.get("voices") or utt.get("voice")
        variant_sel = utt.get("variants") or utt.get("variant")
        if voice_sel is None:
            voice_list = list(voices.values()) or [Voice(id="default")]
        elif isinstance(voice_sel, list):
            voice_list = [_as_voice(v, voices) for v in voice_sel]
        else:
            voice_list = [_as_voice(voice_sel, voices)]
        if variant_sel is None:
            variant_list = list(variants.values())
        elif isinstance(variant_sel, list):
            variant_list = [_as_variant(v, variants) for v in variant_sel]
        else:
            variant_list = [_as_variant(variant_sel, variants)]
        for voice in voice_list:
            for variant in variant_list:
                jid = utt.get("clip_id") or f"{uid}__{voice.id}__{variant.id}"
                jobs.append(
                    Job(
                        id=jid,
                        utterance_id=uid,
                        text=text,
                        language=language,
                        entities=entities,
                        voice=voice,
                        variant=variant,
                        cfg_value=float(utt.get("cfg_value") or defaults.get("cfg_value") or 2.0),
                        inference_timesteps=int(
                            utt.get("inference_timesteps") or defaults.get("inference_timesteps") or 10
                        ),
                        normalize=bool(utt.get("normalize", defaults.get("normalize", True))),
                        notes=utt.get("notes"),
                    )
                )
    return jobs


def compose_prompt(job: Job) -> str:
    bits = [p for p in (job.voice.design, job.variant.style) if p]
    if bits:
        return f"({', '.join(bits)}){job.text}"
    return job.text


def _pcm16_from_floats(samples: list[float]) -> bytes:
    out = bytearray()
    for x in samples:
        n = int(max(-1.0, min(1.0, float(x))) * 32767.0)
        out += struct.pack("<h", n)
    return bytes(out)


def _floats_from_pcm16(pcm: bytes) -> list[float]:
    n = len(pcm) // 2
    return [struct.unpack_from("<h", pcm, i * 2)[0] / 32767.0 for i in range(n)]


def _pcm_to_floats(pcm: bytes, width: int, channels: int) -> list[float]:
    if width not in {1, 2, 4}:
        raise SystemExit(f"unsupported sample width {width}")
    step = width * channels
    out: list[float] = []
    scale = float((1 << (8 * width - 1)) - 1)
    for i in range(0, len(pcm) - step + 1, step):
        acc = 0.0
        for ch in range(channels):
            off = i + ch * width
            if width == 1:
                acc += (pcm[off] - 128) / 127.0
            elif width == 2:
                acc += struct.unpack_from("<h", pcm, off)[0] / scale
            else:
                acc += struct.unpack_from("<i", pcm, off)[0] / scale
        out.append(acc / channels)
    return out


def resample_floats(samples: list[float], src_rate: int, dst_rate: int) -> list[float]:
    if src_rate == dst_rate or not samples:
        return samples
    n_out = max(1, int(round(len(samples) * dst_rate / src_rate)))
    if len(samples) == 1:
        return samples * n_out
    scale = (len(samples) - 1) / (n_out - 1)
    out: list[float] = []
    for i in range(n_out):
        x = i * scale
        lo = int(x)
        hi = min(lo + 1, len(samples) - 1)
        frac = x - lo
        out.append(samples[lo] * (1.0 - frac) + samples[hi] * frac)
    return out


def resample_pcm16_mono(pcm: bytes, src_rate: int, src_width: int, src_channels: int) -> bytes:
    samples = _pcm_to_floats(pcm, src_width, src_channels)
    samples = resample_floats(samples, src_rate, TARGET_RATE)
    return _pcm16_from_floats(samples)


def add_white_noise(pcm: bytes, snr_db: float, seed: int) -> bytes:
    samples = _floats_from_pcm16(pcm)
    if not samples:
        return pcm
    mean_sq = sum(s * s for s in samples) / len(samples)
    noise_p = mean_sq / (10 ** (snr_db / 10)) if mean_sq > 0 else 1e-6
    sigma = noise_p**0.5
    rng = random.Random(seed)
    noisy = [s + rng.gauss(0.0, sigma) for s in samples]
    return _pcm16_from_floats(noisy)


def write_wav_16k_mono(path: Path, pcm: bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(TARGET_RATE)
        wf.writeframes(pcm)


def read_wav_bytes(data: bytes) -> bytes:
    with wave.open(io.BytesIO(data), "rb") as wf:
        return resample_pcm16_mono(
            wf.readframes(wf.getnframes()),
            wf.getframerate(),
            wf.getsampwidth(),
            wf.getnchannels(),
        )


class LocalBackend:
    def __init__(self, model_id: str) -> None:
        try:
            from voxcpm import VoxCPM  # type: ignore
        except ImportError as exc:
            raise SystemExit(
                "local backend needs the optional `voxcpm` package on a GPU box.\n"
                "  pip install -r eval/tts/requirements.txt\n"
                "Or use --backend openai --base-url http://127.0.0.1:8000/v1"
            ) from exc
        print(f"loading {model_id} via voxcpm …", file=sys.stderr)
        self.model = VoxCPM.from_pretrained(model_id)
        self.model_id = model_id

    def synthesize(self, job: Job) -> bytes:
        kwargs: dict[str, Any] = {
            "text": compose_prompt(job),
            "cfg_value": job.cfg_value,
            "inference_timesteps": job.inference_timesteps,
            "normalize": job.normalize,
        }
        if job.voice.reference_wav:
            kwargs["reference_wav_path"] = job.voice.reference_wav
        if job.voice.prompt_wav and job.voice.prompt_text:
            kwargs["prompt_wav_path"] = job.voice.prompt_wav
            kwargs["prompt_text"] = job.voice.prompt_text
        wav = self.model.generate(**kwargs)
        if hasattr(wav, "tolist"):
            samples = [float(x) for x in wav.tolist()]
        else:
            samples = [float(x) for x in wav]
        src_rate = int(getattr(getattr(self.model, "tts_model", None), "sample_rate", 48_000))
        pcm = _pcm16_from_floats(samples)
        return resample_pcm16_mono(pcm, src_rate, 2, 1)


class OpenAIBackend:
    def __init__(self, base_url: str, api_key: str, model_id: str) -> None:
        self.base_url = base_url.rstrip("/")
        self.api_key = api_key
        self.model_id = model_id

    def synthesize(self, job: Job) -> bytes:
        payload: dict[str, Any] = {
            "model": self.model_id,
            "input": compose_prompt(job),
            "voice": job.voice.id or "default",
            "response_format": "wav",
        }
        if job.voice.reference_wav:
            payload["ref_audio"] = _as_audio_ref(job.voice.reference_wav)
        if job.voice.prompt_wav and job.voice.prompt_text:
            payload["prompt_audio"] = _as_audio_ref(job.voice.prompt_wav)
            payload["prompt_text"] = job.voice.prompt_text
        url = self.base_url
        if not url.endswith("/audio/speech"):
            if url.endswith("/v1"):
                url = f"{url}/audio/speech"
            else:
                url = f"{url}/v1/audio/speech"
        req = urllib.request.Request(
            url,
            data=json.dumps(payload).encode("utf-8"),
            headers={
                "Content-Type": "application/json",
                "Authorization": f"Bearer {self.api_key}",
            },
            method="POST",
        )
        try:
            with urllib.request.urlopen(req, timeout=300) as resp:
                data = resp.read()
        except urllib.error.HTTPError as exc:
            body = exc.read().decode("utf-8", errors="replace")
            raise SystemExit(f"TTS HTTP {exc.code}: {body}") from exc
        return read_wav_bytes(data)


def _as_audio_ref(path: str) -> str:
    if path.startswith("http://") or path.startswith("https://") or path.startswith("data:"):
        return path
    raw = Path(path).read_bytes()
    return "data:audio/wav;base64," + base64.b64encode(raw).decode("ascii")


def postprocess(pcm: bytes, job: Job) -> bytes:
    if job.variant.noise == "white" and job.variant.snr_db is not None:
        pcm = add_white_noise(pcm, float(job.variant.snr_db), seed=hash(job.id) & 0xFFFFFFFF)
    if job.variant.speed and abs(job.variant.speed - 1.0) > 1e-3:
        # Cheap rate trick: re-interpret duration. Prefer variant.style for quality.
        new_rate = max(8000, min(48_000, int(TARGET_RATE * job.variant.speed)))
        pcm = resample_pcm16_mono(pcm, new_rate, 2, 1)
    return pcm


def manifest_row(job: Job, wav_rel: str | None, backend: str, model: str, skip: str | None) -> dict:
    return {
        "id": job.id,
        "utterance_id": job.utterance_id,
        "utterance": job.text,
        "language": job.language,
        "entities": job.entities,
        "voice_id": job.voice.id,
        "voice_design": job.voice.design,
        "variant_id": job.variant.id,
        "speed": job.variant.speed,
        "noise": job.variant.noise,
        "snr_db": job.variant.snr_db,
        "audio": wav_rel,
        "sample_rate": TARGET_RATE,
        "channels": 1,
        "backend": backend,
        "model": model,
        "prompt": compose_prompt(job),
        "notes": job.notes,
        "skip_reason": skip,
        "voice": asdict(job.voice),
        "variant": asdict(job.variant),
    }


def self_test() -> int:
    spec = {
        "defaults": {
            "language": "zh-en",
            "voices": [
                {"id": "zh-female-warm", "design": "A warm female Mandarin voice"},
                {"id": "en-male", "design": "A clear adult male English voice"},
            ],
            "variants": [
                {"id": "clean"},
                {"id": "noisy", "noise": "white", "snr_db": 12},
            ],
        },
        "utterances": [
            {
                "id": "zh-001",
                "text": "请把通富微电的研报同步到 PilotDeck",
                "entities": [{"name": "通富微电"}, {"name": "PilotDeck"}],
                "voices": ["zh-female-warm"],
                "variants": ["clean", "noisy"],
            }
        ],
    }
    jobs = expand_spec(spec)
    assert [j.id for j in jobs] == [
        "zh-001__zh-female-warm__clean",
        "zh-001__zh-female-warm__noisy",
    ]
    assert compose_prompt(jobs[0]).startswith("(A warm female Mandarin voice)")
    silence = b"\x00\x00" * 160
    noisy = add_white_noise(silence, 10.0, seed=1)
    assert len(noisy) == len(silence)
    forty_eight = _pcm16_from_floats([0.0, 0.5, 0.0] * 160)
    sixteen = resample_pcm16_mono(forty_eight, 48_000, 2, 1)
    assert abs(len(sixteen) - len(forty_eight) // 3) <= 4
    print("eval/tts/generate.py self-test: ok")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="VoxCPM2 eval WAV generator")
    parser.add_argument("--spec", type=Path, default=Path(__file__).with_name("sample_spec.json"))
    parser.add_argument("--out", type=Path, default=Path("eval/generated"))
    parser.add_argument("--backend", choices=("auto", "local", "openai", "dry-run"), default="auto")
    parser.add_argument("--dry-run", action="store_true")
    parser.add_argument("--base-url", default=os.environ.get("VOXCPM_BASE_URL"))
    parser.add_argument("--api-key", default=os.environ.get("VOXCPM_API_KEY") or os.environ.get("OPENAI_API_KEY") or "not-needed")
    parser.add_argument("--model", default=os.environ.get("VOXCPM_MODEL", DEFAULT_MODEL))
    parser.add_argument("--limit", type=int, default=0)
    parser.add_argument("--skip-existing", action="store_true")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()

    if args.self_test:
        return self_test()

    spec = load_spec(args.spec)
    jobs = expand_spec(spec)
    if args.limit:
        jobs = jobs[: args.limit]

    backend_name = args.backend
    if args.dry_run:
        backend_name = "dry-run"
    elif backend_name == "auto":
        backend_name = "openai" if args.base_url else "local"

    out = args.out
    wav_dir = out / "wavs"
    manifest_path = out / "manifest.jsonl"
    out.mkdir(parents=True, exist_ok=True)

    backend: Any = None
    if backend_name == "local":
        backend = LocalBackend(args.model)
    elif backend_name == "openai":
        if not args.base_url:
            raise SystemExit("--base-url is required for --backend openai")
        backend = OpenAIBackend(args.base_url, args.api_key, args.model)

    rows: list[dict] = []
    for i, job in enumerate(jobs, 1):
        rel = f"wavs/{job.id}.wav"
        dest = out / rel
        skip = None
        if backend_name == "dry-run":
            skip = "dry-run"
            print(f"[{i}/{len(jobs)}] dry-run {job.id}")
        elif args.skip_existing and dest.exists():
            skip = "exists"
            print(f"[{i}/{len(jobs)}] skip {job.id}")
        else:
            print(f"[{i}/{len(jobs)}] synth {job.id}", file=sys.stderr)
            pcm = postprocess(backend.synthesize(job), job)
            write_wav_16k_mono(dest, pcm)
        rows.append(manifest_row(job, None if skip == "dry-run" else rel, backend_name, args.model, skip))

    manifest_path.write_text(
        "".join(json.dumps(r, ensure_ascii=False) + "\n" for r in rows),
        encoding="utf-8",
    )
    print(f"wrote {len(rows)} rows → {manifest_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
