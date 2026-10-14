# smartvoice-asr

**职责 / Responsibility:** ASR 后端。M1 实现 **whisper.cpp**（`whisper-rs`）。

- 模型按 `models/manifest.toml` 首次运行下载，并用官方 **SHA-1** 校验
- 默认 `whisper-base`；CI 用 `whisper-tiny`
- `SenseVoice` / `OmniServer` 仍为占位

```bash
./scripts/download-models.sh whisper-tiny
SMARTVOICE_WHISPER_MODEL=$HOME/.cache/smartvoice/models/ggml-tiny.bin \
  cargo test -p smartvoice-asr --test transcribe_wav
```

**里程碑 / Milestone:** **M1**
