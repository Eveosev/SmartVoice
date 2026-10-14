# smartvoice-asr

**职责 / Responsibility:** ASR 后端。M1 实现 **whisper.cpp**（`whisper-rs`）。

- 模型按 `models/manifest.toml` 首次运行下载，并用官方 **SHA-1**（以及已知的 size / SHA-256）校验
- 查找顺序：`SMARTVOICE_MODELS_DIR` → 设置里的目录 → 平台缓存（macOS 为 `~/Library/Caches/smartvoice/models`）→ `~/.cache/smartvoice/models`
- 已有合法文件直接用，不重复下载；缺失时写入平台缓存（先 `.part` 再原子 rename）
- 默认 `whisper-base`；CI 用 `whisper-tiny`
- 识别语言默认 **zh**（可设 `en` / `auto`）；中文会带简体初始 prompt，避免被自动检成英语
- `SenseVoice` / `OmniServer` 仍为占位

```bash
./scripts/download-models.sh whisper-tiny
SMARTVOICE_WHISPER_MODEL=$HOME/.cache/smartvoice/models/ggml-tiny.bin \
  cargo test -p smartvoice-asr --test transcribe_wav
```

**里程碑 / Milestone:** **M1**
