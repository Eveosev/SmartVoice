# Third-party notices

SmartVoice itself is MIT (see [LICENSE](LICENSE)). The following projects
are used or optionally invoked; their licenses apply to those components.

## VoxCPM / VoxCPM2

- Project: [OpenBMB/VoxCPM](https://github.com/OpenBMB/VoxCPM)
- Copyright: OpenBMB and contributors
- License: [Apache License 2.0](https://www.apache.org/licenses/LICENSE-2.0)
- Used as an **optional eval-only** TTS backend (`eval/tts/`) to synthesize
  term-accuracy audio (voice design / cloning, 30 languages and Chinese
  dialects, 48 kHz, downsampled to 16 kHz mono). Not bundled, not linked
  into the desktop app, and not downloaded or executed in CI.
- Serving (also optional, same license family / Apache-2.0 stacks):
  [vLLM-Omni](https://github.com/vllm-project/vllm-omni) or Nano-vLLM
  exposing an OpenAI-compatible `/v1/audio/speech` API.

## whisper.cpp (via whisper-rs)

- Project: [ggerganov/whisper.cpp](https://github.com/ggml-org/whisper.cpp)
- License: MIT
- Used at runtime for local ASR. Model weights are downloaded on first use
  per `models/manifest.toml` and are not stored in this repository.

Other Rust/npm crates keep their own license files in the dependency tree
(`cargo license` / `npm license`). Do not vendor proprietary voice-typing
code or assets; see [CONTRIBUTING.md](CONTRIBUTING.md).
