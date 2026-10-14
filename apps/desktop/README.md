# apps/desktop

**职责 / Responsibility:** Tauri 2 桌面外壳 + React/TypeScript UI。

| 窗口 | 路径 | 用途 |
|---|---|---|
| 主界面 Hub | `src/windows/main` | 历史、词典/知识库、设置 |
| 录音悬浮条 | `src/windows/recording-overlay` | 按住说话时的状态条 |
| Ask 卡片 | `src/windows/ask-card` | Ask anything 结果，可一键替换 |

Rust 入口在 `src-tauri/`，调用 `smartvoice-core`。当前环境未装 WebKitGTK，因此 **未把 `tauri` crate 加进依赖**，`src-tauri` 是可编译的占位二进制；`tauri.conf.json` 与 capabilities 已按 Tauri 2 写好，M0 在具备系统 WebView 后接入。

**里程碑 / Milestone:** **M0** 外壳、托盘、设置窗；**M1** 悬浮条与历史。

```bash
# UI only
npm install
npm run typecheck -w @smartvoice/desktop

# Rust shell placeholder
cargo build -p smartvoice-desktop
```
