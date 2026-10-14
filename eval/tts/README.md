# eval/tts

Offline **VoxCPM2** batch synthesizer for the personal-KB term-accuracy set.

This directory is an **optional** dependency. The desktop app, `cargo test`,
and GitHub Actions do **not** install `voxcpm` or download the 2B TTS weights.
CI keeps the tiny `espeak-ng` fixture in `eval/fixtures/`.

## Why VoxCPM2

[OpenBMB VoxCPM](https://github.com/OpenBMB/VoxCPM) (VoxCPM2, ~2B, Apache-2.0)
does tokenizer-free TTS in 30 languages plus Chinese dialects, with voice
design and cloning, 48 kHz output. Serving stacks (vLLM-Omni, Nano-vLLM)
expose an OpenAI-compatible `/v1/audio/speech` API. We downsample to
**16 kHz mono PCM** so the clips match SmartVoice ASR.

Run synthesis on a local NVIDIA box (24 GB class, e.g. RTX 3090). Do not
put this job on GitHub-hosted runners.

## Spec

`sample_spec.yaml` / `sample_spec.json` — same content.

| Field | Meaning |
|---|---|
| `defaults.voices[].design` | VoxCPM2 voice-design tag (wrapped in parentheses) |
| `defaults.voices[].reference_wav` | Optional clone prompt (no transcript) |
| `defaults.voices[].prompt_wav` + `prompt_text` | Hi-Fi continuation clone |
| `defaults.variants` | `style` (speed/emotion tag), `noise`/`snr_db` (post-process) |
| `utterances[]` | Ground-truth sentence, `entities`, language, voice/variant grid |

JSONL is also accepted: each line is one utterance (optionally already
flattened with a single `voice` / `variant`).

## Generate

```bash
# Expand only (stdlib; used in CI)
python3 eval/tts/generate.py --spec eval/tts/sample_spec.json --dry-run --out /tmp/sv-tts

# Local voxcpm on a GPU box
pip install -r eval/tts/requirements.txt
python3 eval/tts/generate.py --spec eval/tts/sample_spec.yaml --backend local --out eval/generated

# OpenAI-compatible server (vLLM-Omni)
#   vllm serve openbmb/VoxCPM2 --omni --port 8000
python3 eval/tts/generate.py --spec eval/tts/sample_spec.yaml \
  --backend openai --base-url http://127.0.0.1:8000/v1 --out eval/generated
```

Outputs (gitignored under `eval/generated/`):

- `wavs/<utterance>__<voice>__<variant>.wav` — 16 kHz mono s16le
- `manifest.jsonl` — ground-truth `utterance`, `entities`, `audio`, voice/variant metadata

Score with `eval/scripts/eval_asr.py` after you have ASR hypotheses.

## Attribution

VoxCPM / VoxCPM2 is Apache-2.0. See [THIRD_PARTY.md](../../THIRD_PARTY.md).
Weights are not vendored.
