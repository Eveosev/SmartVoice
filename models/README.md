# models

**只提交清单，不提交权重。** 哈希在 `manifest.toml`（whisper.cpp 官方 SHA-1）。

```bash
./scripts/download-models.sh whisper-base
# 文件默认在 ~/.cache/smartvoice/models/
```

应用查找顺序：`SMARTVOICE_MODELS_DIR` → 设置中的模型目录 → 平台缓存（macOS 为 `~/Library/Caches/smartvoice/models`）→ `~/.cache/smartvoice/models`。脚本预下载的 XDG 路径在 macOS 上也会被找到，不会重新下载。

默认档位（a）：whisper.cpp `whisper-base`。CI 用 `whisper-tiny`。可选 `whisper-small`。
