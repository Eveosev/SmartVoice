# smartvoice-hotkey

**职责 / Responsibility:** 全局热键。默认按住 Right Alt 听写；翻译与 Ask 可另绑。

**平台:**
- Linux：**evdev**（`/dev/input`，`input` 组 + udev），X11/Wayland portal 兜底
- macOS：CGEventTap
- Windows：`SetWindowsHookEx` / 等价封装

**里程碑 / Milestone:** **M1** 基础监听；**M3** 多模式绑定。

当前为可编译占位，不读取真实输入设备。
