# SmartVoice 架构总览

0.1.0 已交付能力和待实现项见[功能现状](FEATURE_STATUS.md)。

本文是对 `docs/design/` 三份设计文档的工程落地说明。实现以本仓库代码为准；设计文档描述目标行为，不绑定任何专有实现。

## 定位

本地优先的桌面听写：热键按住说话 → 16 kHz PCM → 本地 ASR →（可选）知识库实体检索 → 本地/兼容接口 LLM 润色 → 插入当前输入框。默认不上传音频、上下文或遥测。

## 进程与窗口

```
Tauri 2 shell (apps/desktop)
  - Hub (main window)
  - Recording overlay
  - Ask card
  - System tray
        |
       IPC
        v
smartvoice-core Session pipeline
```

Rust 侧按 crate 拆分，全部在同一进程（后续 sidecar 仅用于常驻模型服务）。

## 模块

| Crate | 职责 | 里程碑 |
|---|---|---|
| `smartvoice-audio` | 16 kHz 单声道 PCM、VAD | M1 |
| `smartvoice-hotkey` | 全局热键；Linux evdev；macOS CGEventTap（keycode only） | M1 |
| `smartvoice-asr` | ASR trait：whisper.cpp；流式主路径是 sglang-omni MLX 上的 Qwen3-ASR | M1，流式见下文 |
| `smartvoice-llm` | OpenAI 兼容 + Ollama；自写 prompt | M2 / M3 |
| `smartvoice-kb` | 实体卡片、匹配、两阶段检索、自动学习 | M2 |
| `smartvoice-storage` | 本地 SQLite、迁移；SQLCipher 待接入 | M0–M2 |
| `smartvoice-inject` | IBus/Fcitx5 / 剪贴板粘贴 / AX / SendInput | M1 / M4 |
| `smartvoice-context` | 按应用、默认关的上下文 | M4 |
| `smartvoice-sync` | E2E 同步 stub | M5 |
| `smartvoice-core` | 管线编排 | M0+ |

## 模型档位

- **默认 (a)**：whisper.cpp 或 SenseVoice + 小型文本 LLM（Ollama / llama.cpp）。CPU 笔记本可用。
- **可选 (b)**：本机已运行的全模态服务（如 MiniCPM-o），经 OpenAI 兼容接口接入。Tauri 日后可做 sidecar 启停与空闲卸载。

权重不进仓库，见 `models/manifest.toml`。

## 知识库（两阶段）

1. 流式稳定片段：精确 + 拼音匹配 → 会话候选池 → 更新 ASR 热词；**不改文本**。
2. 松手后：全量再匹配、丢弃失效命中、消歧、Top-N 卡片注入润色 prompt。
3. 低端设备降级为结束时单阶段检索。

本版数据写入本地 SQLite，学习结果写入本地 `misrecognitions`。

## 数据与隐私

- 库表见 `crates/storage/schema/0001_init.sql`。
- 上下文、截图、同步、遥测默认关闭。
- 默认剪贴板写入器尚不能识别密码框；用户应在普通文本框听写。
- 首次下载模型、检查更新、用户自带云端 API Key 是仅有的可选联网点。

## 边说边出字

流式听写已经立项，不再放在「M5 / 非目标」里。方案、PRD、现状摸底和设计稿在 [streaming/STREAMING_TECH_DESIGN.md](streaming/STREAMING_TECH_DESIGN.md)、[streaming/STREAMING_PRD.md](streaming/STREAMING_PRD.md)、[streaming/CURRENT_PIPELINE.md](streaming/CURRENT_PIPELINE.md)。浏览器目录是 [streaming/index.html](streaming/index.html)。

主路径是本机 sglang-omni（MLX）+ Qwen3-ASR 的原生流式接口。whisper 滚动伪流式只在 sglang-omni 不可用时使用。局域网和云不做 HTTP 短窗，等服务端有原生流式再接。用户自填的 `api_url` 不可达时警告，降级必须确认。每个开关都能在设置里关掉。浮窗保持可拖动；浅色用暖色，深色沿用绿色。

知识库两阶段里的「说话中只召回、不改字」仍是目标，排在流式里程碑 1 之后。

## 当前状态

**M0 + M1：** Tauri 2 主窗口 / 录音悬浮条 / 托盘已接通。听写路径为本地 16 kHz PCM → whisper.cpp（`whisper-rs`）→ 剪贴板 + 模拟粘贴 → SQLite `history`。模型按 `models/manifest.toml` 首次下载并用官方 SHA-1 校验。默认模型 `whisper-base`。无遥测；除模型下载外不发起网络请求。LLM 润色、知识库、IBus 直接插入仍为后续里程碑。边说边出字的代码按技术方案 §19 逐个 PR 进入，合入之前运行时仍是上面的批量路径。
