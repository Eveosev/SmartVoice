# smartvoice-asr

**职责 / Responsibility:** ASR 后端。M1 实现 **whisper.cpp**（`whisper-rs`）。

- 模型按 `models/manifest.toml` 首次运行下载，并用官方 **SHA-1**（以及已知的 size / SHA-256）校验
- 查找顺序：`SMARTVOICE_MODELS_DIR` → 设置里的目录 → 平台缓存（macOS 为 `~/Library/Caches/smartvoice/models`）→ `~/.cache/smartvoice/models`
- 每个模型一个文件夹，文件夹名是模型 id。文件模型是 `{根}/{id}/{文件名}`，目录模型的路径就是 `{根}/{id}`，也可直接作为 sglang-omni 的 `--model`
- 启动时把根目录上的 `ggml-*.bin` 挪进对应文件夹。目标已在、或跨卷复制失败时保留原文件，只记日志。`Qwen3-ASR-0.6B-hf` 这类别名目录认成已下载，不改名、不删 `.git`；映射写在 `{根}/.smartvoice-layout.json`。`.part` 不自动删
- `qwen3-asr-0.6b` 的元数据标明该目录可直接作为 sglang-omni 的 `--model` 路径（来源：用户实测确认），不标注需要转换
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
