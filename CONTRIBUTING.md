# Contributing to SmartVoice

感谢你愿意一起做一款本地优先、可离线的开源语音听写工具。

Thank you for helping build a local-first, offline-capable voice dictation app.

## Clean-room rule（必须遵守）

SmartVoice is a **clean-room** project. We implement features from independently written design docs and public APIs only.

**Do not** contribute, paste, or check in any of the following from Typeless or any other proprietary voice-typing product:

- Source code, obfuscated bundles, native libraries (`.so` / `.dll` / `.dylib`)
- Prompts, system instructions, or model templates
- Icons, sounds, fonts, illustrations, or other assets
- Database dumps, settings files, tokens, or user data
- Reverse-engineered internals beyond what is already summarized in `docs/design/`

If you have those products installed, do not copy from their install directories. Write new code, new prompts (`prompts/`), and new UI.

违反此规则的 PR 会被关闭，相关提交会从历史中移除。

## 语言 / Language

- 设计文档与用户可见文案：中文优先，关键说明可附英文。
- 代码标识符、提交信息：英文。
- Issue / PR：中英均可。

## 开发环境

- Rust 1.90+（见 `rust-toolchain.toml`；Tauri 2 / whisper-rs 需要较新工具链）
- Node.js 20+
- Tauri 2 / 录音：
  - Linux: `libwebkit2gtk-4.1-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `libasound2-dev`, `libxdo-dev`, `cmake`, `g++`, `pkg-config`（`CC=gcc CXX=g++`；勿用 clang 当 c++，链接 `-lstdc++` 会失败）
  - macOS: Xcode CLT
  - Windows: WebView2

```bash
cargo build --workspace
cargo test --workspace
npm install
npm run typecheck
npm run dev
```

模型权重不要提交。清单在 `models/manifest.toml`，下载脚本见 `scripts/download-models.sh`。全局热键：Linux 需要 `input` 组；macOS 需要辅助功能 + 输入监控（实现只读 keycode，避免 TSM 主线程断言）。

## 从源码打包 macOS 测试版

在 Apple Silicon Mac 上安装依赖后，执行以下命令。首次构建会下载并校验随应用附带的标点模型。

```sh
npm ci
SMARTVOICE_VERSION=0.1.0-beta.2 npm run package:dmg
```

DMG 和 SHA-256 校验文件位于 `target/release/bundle/dmg/`。系统设计见[架构说明](docs/architecture.md)，语音评估见[评估说明](eval/README.md)。

## 提交约定

- 一个 PR 做一件事，并标明对应里程碑（M0–M5）。
- 新 crate / 窗口先补 README（职责 + 里程碑）。
- 涉及听写质量的改动，尽量补 `eval/` 用例。VoxCPM2 合成只在本地 GPU 跑，不要加进 CI。
- 不要默认打开遥测或上下文采集。

## 行为准则

保持尊重、就事论事。骚扰或歧视不可接受。
