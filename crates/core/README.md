# smartvoice-core

**职责 / Responsibility:** 编排听写管线，供 Tauri 外壳调用。

`热键按下 → 16k PCM → 本地下载/校验 ggml → whisper.cpp → 剪贴板粘贴 → 写入 history`

M1 **不**调用云端、不做 LLM 润色。可用 `ScriptedBackend` 做单测。

**里程碑 / Milestone:** **M0** 门面 + 设置；**M1** 真实采集 / ASR / 插入。
