# smartvoice-hotkey

**职责 / Responsibility:** 全局热键。默认按住 Right Alt / Right Option 听写；可配置。

**平台:**
- Linux：**evdev**（`/dev/input`，需要 `input` 组，见 `scripts/setup-linux-input.sh`）
- macOS：listen-only **CGEventTap**（`kCGEventKeyDown` / `keyUp` / `kCGEventFlagsChanged`）。只读虚拟 keycode 与修饰键 flags（Right Option = **61**），**不**调用 TSM / `UCKeyTranslate` / 键盘布局转字符。回调只往通道里塞事件；听写 / 粘贴在独立 worker 上跑。`kCGEventTapDisabledByTimeout` 会重新 enable tap。
- Windows：`rdev`（低级钩子）

没有权限时应用仍可通过主窗口 / 悬浮条按钮录音。

**macOS 权限：** 系统设置 → 隐私与安全性 → **辅助功能（Accessibility）** 与 **输入监控（Input Monitoring）** 中勾选 SmartVoice（`npm run dev` 的调试二进制也要勾选）。改权限后需重启应用。

**里程碑 / Milestone:** **M1**
