# models

**只提交清单，不提交权重。** 哈希在 `manifest.toml`（whisper.cpp 官方 SHA-1）。

```bash
./scripts/download-models.sh whisper-base
# 文件默认在 ~/.cache/smartvoice/models/whisper-base/ggml-base.bin
```

每个模型一个文件夹，文件夹名就是模型 id：

```text
~/.cache/smartvoice/models/
  whisper-base/ggml-base.bin
  whisper-base/model.json
  qwen3-asr-0.6b/config.json
  qwen3-asr-0.6b/model.safetensors
  qwen3-asr-0.6b/model.json
  .smartvoice-layout.json
```

`qwen3-asr-0.6b` 是目录模型。Hugging Face `Qwen/Qwen3-ASR-0.6B-hf` 的 safetensors 目录可以直接作为 sglang-omni 的 `--model` 路径，不需要转换。若目录名仍是 `Qwen3-ASR-0.6B-hf`，启动时认成已下载，不改名、不删 `.git`，映射写在 `.smartvoice-layout.json`，并注明可直接作为 `--model`（来源：用户实测确认）。规范名可以在模型页确认后再改。

应用查找顺序：`SMARTVOICE_MODELS_DIR` → 设置中的模型目录 → 平台缓存（macOS 为 `~/Library/Caches/smartvoice/models`）→ `~/.cache/smartvoice/models`。脚本预下载的 XDG 路径在 macOS 上也会被找到，不会重新下载。根目录上旧的 `ggml-*.bin` 会在启动时挪进对应文件夹；目标已存在或搬迁失败时原文件保留。`.part` 不会自动删除。体积统计忽略 `.git`。

默认档位（a）：whisper.cpp `whisper-base`。CI 用 `whisper-tiny`。可选 `whisper-small`。
