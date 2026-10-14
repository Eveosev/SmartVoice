# smartvoice-inject

**职责 / Responsibility:** 把结果写入当前输入框。

| 后端 | 平台 | 阶段 |
|---|---|---|
| Clipboard + 模拟粘贴（Linux/Windows: enigo / xdotool / wtype） | 全平台兜底 | **M1** |
| IBus / Fcitx5 `commit_text` | Linux | **M4** stub |
| AX / Cmd+V | macOS | **M1** clipboard + raw CGEvent `kVK_ANSI_V` (9) + Command flags；**不**走 enigo / TSM；AX 在 M4 |
| SendInput / UIA | Windows | **M1** clipboard+paste |

**必须**避开密码框。无显示环境时剪贴板可能失败，听写历史仍会保存。
