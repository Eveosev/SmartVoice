# models

**只提交清单，不提交权重。** 哈希在 `manifest.toml`（whisper.cpp 官方 SHA-1）。

```bash
./scripts/download-models.sh whisper-base
# 文件默认在 ~/.cache/smartvoice/models/
```

默认档位（a）：whisper.cpp `whisper-base`。CI 用 `whisper-tiny`。可选 `whisper-small`。
