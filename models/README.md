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
  Qwen3-ASR-0.6B-hf/config.json
  Qwen3-ASR-0.6B-hf/model.safetensors
```

文件夹名来自清单的 `dir`。`Qwen3-ASR-0.6B-hf` 与 Hugging Face 仓库名一致，该目录可以直接作为 sglang-omni 的 `--model` 路径（来源：用户实测确认）。读取时只看下一级目录名，对上 `dir` 即已下载。根目录散落的文件忽略，客户端不移动、不改名。不在清单里的 ggml 或 Hugging Face 子目录会在模型页列为本地自定义模型，但不启用。`model.json` 可选，没有也不影响识别。`.part` 不会自动删除。体积统计忽略 `.git`。

应用查找顺序：`SMARTVOICE_MODELS_DIR` → 设置中的模型目录 → 平台缓存（macOS 为 `~/Library/Caches/smartvoice/models`）→ `~/.cache/smartvoice/models`。脚本预下载的 XDG 路径在 macOS 上也会被找到，不会重新下载。

默认档位（a）：whisper.cpp `whisper-base`。CI 用 `whisper-tiny`。可选 `whisper-small`。
