# smartvoice-asr

**职责 / Responsibility:** ASR 后端 trait 与实现占位。

| 后端 | 说明 | 默认 |
|---|---|---|
| `WhisperCpp` | whisper.cpp / whisper-rs（CUDA/Metal/Vulkan） | **是**（档位 a） |
| `SenseVoice` | sherpa-onnx SenseVoice / Paraformer，中文更好 | 可选 |
| `OmniServer` | 本地 OpenAI 兼容 / realtime 服务（MiniCPM-o、vLLM-Omni、llama-server） | 可选档位 b |

请求带知识库 **hotwords** / `initial_prompt`。流式热词更新在 **M5**。

**里程碑 / Milestone:** **M1** 本地转写；**M5** 流式。
