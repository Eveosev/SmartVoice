# SmartVoice

本地优先、开源的 AI 语音听写桌面应用。按住热键说话，松开后把带标点的文本插入当前输入框。默认全程可离线。

Local-first, open-source AI voice dictation for the desktop. Hold a hotkey, speak, release — punctuated text is inserted into the focused field. Offline by default.

SmartVoice is a **clean-room** alternative to commercial voice-typing products. The design is original; we do not use any proprietary code, assets, or prompts.

## 原则 / Principles

- **本地优先**：录音、转写、润色、知识库、修改学习默认都在本机完成。
- **可插拔后端**：默认 ASR（whisper.cpp / SenseVoice）+ 小型文本 LLM；可选全模态本地服务（如 MiniCPM-o）。
- **个人知识库**：实体卡片 + 拼音/别名匹配 + ASR 热词偏置 + 两阶段流式检索。
- **隐私**：SQLCipher 加密本地库；上下文采集默认关闭、按应用授权；端到端同步为后续里程碑。
- **无遥测默认**：崩溃上报需用户确认。

## 仓库结构 / Layout

```
apps/desktop/     Tauri 2 外壳 + React/TS 窗口（录音悬浮条、主界面、Ask 卡片）
crates/           Rust 核心：audio / hotkey / asr / llm / kb / storage / inject / context / sync / core
prompts/          自写润色 / 翻译 / Ask 模板（禁止拷贝第三方专有 prompt）
models/           模型清单（仅 manifest，不含权重）
docs/             架构说明与设计文档
eval/             术语准确率：espeak CI 夹具 + VoxCPM2 离线合成（可选）+ WER/CER 脚本
scripts/          开发与 Linux 输入设备辅助脚本
```

## 里程碑 / Milestones

| 阶段 | 目标 |
|---|---|
| **M0** | 仓库 / CI、Tauri 外壳、设置存储、托盘 |
| **M1** | MVP：热键录音 → 本地 ASR → 剪贴板粘贴；悬浮条；历史 |
| **M2** | 个人词典 + 知识库 + 两阶段实体检索；LLM 润色 |
| **M3** | 翻译模式；Ask anything 结果卡片 |
| **M4** | IBus/Fcitx5 直接插入、AT-SPI/AX/UIA 上下文、按应用语气 |
| **M5** | 流式识别、自动学词、打包发布、可选 E2E 同步 |

**M0 + M1 已接通：** 真实 Tauri 2 窗口与托盘、可配置热键（默认 Right Alt）、16 kHz 录音、whisper.cpp 本地转写（首次运行按 manifest 下载并校验哈希）、剪贴板粘贴、SQLite 历史。无遥测；除模型下载外不联网。

## 开发 / Development

Linux 依赖：`libwebkit2gtk-4.1-dev` `libayatana-appindicator3-dev` `librsvg2-dev` `libasound2-dev` `libxdo-dev` `cmake` `g++` `pkg-config`。Rust 1.90+（见 `rust-toolchain.toml`）。编译 whisper.cpp 请用 gcc/g++（`CC=gcc CXX=g++`；仓库已在 `.cargo/config.toml` 把 Linux linker 设为 g++）。

```bash
npm install
./scripts/download-models.sh whisper-base   # 默认写入 ~/.cache/smartvoice/models/whisper-base/；macOS 应用也会搜这里
npm run dev                                 # Tauri 2 + Vite

# 只测 Rust
cargo test --workspace
# 带 tiny 模型的 WAV 集成测试
./scripts/download-models.sh whisper-tiny
SMARTVOICE_WHISPER_MODEL=$HOME/.cache/smartvoice/models/whisper-tiny/ggml-tiny.bin \
  cargo test -p smartvoice-asr --test transcribe_wav
```

按住全局热键说话。Linux 需 `input` 组（`scripts/setup-linux-input.sh`）。macOS 需在「系统设置 → 隐私与安全性」里打开 **辅助功能** 和 **输入监控**（热键只认 keycode，不走 TSM）。没有热键权限时用主窗口按钮。松开后转写并尝试粘贴到当前输入框。

## macOS 测试版

在 [GitHub Releases](https://github.com/Eveosev/SmartVoice/releases) 下载与芯片架构对应的 DMG。打开后把 SmartVoice 拖入 Applications，从「应用程序」启动。在「模型选择」里下载听写模型，完成后点「使用」。普通话和粤语可先试 SenseVoice-Small。跨应用按键需要输入监控，自动粘贴需要辅助功能，录音需要麦克风权限。

本机构建 Apple Silicon 内测包时，在仓库根目录执行以下命令。版本号示例与测试标签对应。

```sh
npm ci
SMARTVOICE_VERSION=0.1.0-beta.1 npm run package:dmg
```

产物和 SHA-256 校验文件位于 `target/release/bundle/dmg/`。打包器也可接受已构建的 `.app` 路径及输出目录。

## 文档 / Docs

- [架构总览](docs/architecture.md)
- [设计：架构与 clean-room 计划](docs/design/REPORT.md)
- [设计：本地模型与本地数据](docs/design/LOCAL_PLAN.md)
- [设计：个人知识库](docs/design/KB_DESIGN.md)
- [M2 个人词典 / 知识库 / 实体检索设计](docs/KB_DESIGN.md)

评估音频：CI 只用 `eval/fixtures/hello_smartvoice.wav`。完整术语集用 VoxCPM2 在 GPU 盒上离线合成，见 [eval/README.md](eval/README.md)。

## 许可 / License

[MIT](LICENSE)。第三方（含可选、Apache-2.0 的 VoxCPM2）见 [THIRD_PARTY.md](THIRD_PARTY.md)。

## 贡献 / Contributing

请阅读 [CONTRIBUTING.md](CONTRIBUTING.md)。**禁止**引入任何专有产品的代码、资源、prompt 或二进制。
