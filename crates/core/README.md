# smartvoice-core

**职责 / Responsibility:** 编排整条听写管线，供 Tauri 外壳调用。

`热键按下 → 16k PCM → ASR（热词）→ KB 两阶段检索 → LLM 润色/翻译/Ask → 文本插入`

**里程碑 / Milestone:** **M0** 门面；**M1** 接通采集/ASR/插入；**M2+** 接通 KB 与 LLM。
