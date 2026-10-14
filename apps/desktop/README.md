# apps/desktop

**职责 / Responsibility:** Tauri 2 桌面外壳 + React/TypeScript UI。

| 窗口 | 路径 | 用途 |
|---|---|---|
| 主界面 Hub | `src/windows/main` | 设置（热键 / 模型 / 麦克风）、历史、录音按钮 |
| 录音悬浮条 | `src/windows/recording-overlay` | idle / recording / transcribing |
| Ask 卡片 | `src/windows/ask-card` | M3 占位 |

系统托盘：打开主窗口、开始/结束听写、退出。

**里程碑 / Milestone:** **M0** 外壳、托盘、设置；**M1** 热键、录音、转写、粘贴、历史。

## 运行

Linux 依赖：

```bash
sudo apt install libwebkit2gtk-4.1-dev libayatana-appindicator3-dev \
  librsvg2-dev libssl-dev libasound2-dev libxdo-dev cmake g++ pkg-config
# whisper-rs-sys 需要 gcc/g++；仓库已设置 RUSTFLAGS linker=g++
```

```bash
npm install
# 可选：预先下载默认模型（写入 ~/.cache/smartvoice/models；macOS 应用也会搜这里）
./scripts/download-models.sh whisper-base

# 开发（Vite + Tauri）
npm run tauri -w @smartvoice/desktop -- dev

# 只编 Rust 外壳
cargo build -p smartvoice-desktop
```

Linux 全局热键需要用户在 `input` 组，见 `scripts/setup-linux-input.sh`。macOS 需要「辅助功能」和「输入监控」权限（Right Option = keycode 61；不调用 TSM）。没有权限时用主窗口按钮录音。
