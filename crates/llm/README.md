# smartvoice-llm

**职责 / Responsibility:** 润色 / 翻译 / Ask 的文本 LLM 后端。

- **OpenAI 兼容**：OpenAI、DeepSeek、Qwen、llama.cpp server、用户自建网关
- **Ollama**：本机默认小模型（1–4B）
- Prompt **只**来自仓库 `prompts/`（自写，clean-room）
- 润色请求可注入知识库实体卡片（M2）

**里程碑 / Milestone:** **M2** 润色；**M3** 翻译与 Ask。默认小模型；全模态 omni 走 `smartvoice-asr` 的 `OmniServer`。
