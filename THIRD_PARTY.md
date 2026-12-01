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

## Dictation punctuation

Desktop builds bundle the Alibaba / DAMO Academy FunASR CT-Transformer Chinese/English punctuation weights in sherpa-onnx INT8 ONNX format. The model notice and Apache License 2.0 accompany the weights in the application resources. [Original model](https://modelscope.cn/models/iic/punc_ct-transformer_zh-cn-common-vocab272727-pytorch) · [ONNX distribution](https://github.com/k2-fsa/sherpa-onnx/releases/tag/punctuation-models)

## Unicode Unihan

The local Cantonese pronunciation index uses the default tone-bearing readings from the Unicode 17.0.0 Unihan kCantonese field. [Source data](https://www.unicode.org/Public/17.0.0/ucd/Unihan.zip) · [Unicode license](crates/kb/data/UNICODE-LICENSE.txt)
