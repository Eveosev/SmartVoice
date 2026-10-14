# scripts

| 脚本 | 用途 | 里程碑 |
|---|---|---|
| `download-models.sh` | 按 `models/manifest.toml` 下载 ggml 并校验 SHA-1 | M1 |
| `setup-linux-input.sh` | Linux evdev：`input` 组与 udev 说明 | M1 |

```bash
./scripts/download-models.sh whisper-tiny
./scripts/download-models.sh whisper-base
```

不要把下载的权重提交进 git。
