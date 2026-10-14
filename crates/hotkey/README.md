# smartvoice-hotkey

**职责 / Responsibility:** 全局热键。默认按住 Right Alt 听写；可配置。

**平台:**
- Linux：**evdev**（`/dev/input`，需要 `input` 组，见 `scripts/setup-linux-input.sh`）
- macOS / Windows：`rdev`

没有权限时应用仍可通过主窗口 / 悬浮条按钮录音。

**里程碑 / Milestone:** **M1**
