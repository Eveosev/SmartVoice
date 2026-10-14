# smartvoice-inject

**职责 / Responsibility:** 把结果写入当前输入框。

| 后端 | 平台 | 阶段 |
|---|---|---|
| Clipboard + 模拟粘贴 | 全平台兜底 | **M1** |
| IBus / Fcitx5 `commit_text` | Linux | **M4** |
| AX / Cmd+V | macOS | **M4** |
| SendInput / UIA | Windows | **M4** |

**必须**避开密码框。当前为 trait + 空实现。
