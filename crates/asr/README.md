# smartvoice-asr

**职责 / Responsibility:** ASR 后端。M1 实现 **whisper.cpp**（`whisper-rs`）。

- 模型按 `models/manifest.toml` 首次运行下载，并用官方 **SHA-1**（以及已知的 size / SHA-256）校验
- 查找顺序：`SMARTVOICE_MODELS_DIR` → 设置里的目录 → 平台缓存（macOS 为 `~/Library/Caches/smartvoice/models`）→ `~/.cache/smartvoice/models`
- 每个模型一个文件夹，文件夹名是清单里的 `dir`（上游仓库名或稳定短名）。文件模型是 `{根}/{dir}/{文件名}`，目录模型的路径就是 `{根}/{dir}`
- 只扫描 `models/` 的下一级子目录，目录名对上 `dir` 就是已下载。根目录散落的文件忽略。客户端不移动、不改名用户的文件。不在清单里、但能看出是 ggml 或 Hugging Face 的子目录只列出、不启用。`model.json` 可选，缺失不影响识别。`.part` 不自动删
- Qwen3-ASR 使用 MLX 4-bit 的完整目录，详见[模型索引](../../docs/MODEL_INDEX.md)。
- 已有合法文件直接用，不重复下载；缺失时写入平台缓存的模型文件夹（先 `.part` 再原子 rename）
- 默认 `whisper-base`；CI 用 `whisper-tiny`
- 识别语言默认 **zh**（可设 `en` / `auto`）；中文会带简体初始 prompt，避免被自动检成英语
- `SenseVoice` / `OmniServer` 仍为占位

```bash
./scripts/download-models.sh whisper-tiny
SMARTVOICE_WHISPER_MODEL=$HOME/.cache/smartvoice/models/whisper-tiny/ggml-tiny.bin \
  cargo test -p smartvoice-asr --test transcribe_wav
```

**里程碑 / Milestone:** **M1**
