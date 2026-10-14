# Typeless 开源版：本地模型与本地数据方案

来源：
- vLLM-Omni 部署说明：https://github.com/vllm-project/vllm-omni/blob/main/recipes/OpenBMB/MiniCPM-o-4_5.md
- 模型卡：https://huggingface.co/openbmb/MiniCPM-o-4_5
- 量化版本：https://huggingface.co/openbmb/MiniCPM-o-4_5-gguf 、-awq 、-GPTQ（https://huggingface.co/openbmb）
- Mac 端部署指南：https://github.com/OpenSQZ/MiniCPM-V-CookBook/blob/main/demo/web_demo/WebRTC_Demo/README.md

## 1. 本地部署小型全模态模型（MiniCPM-o 4.5）

### 已核实的数据（来自模型卡）
- 共 9B 参数，由 SigLip2 + Whisper-medium + CosyVoice2 + Qwen3-8B 组成。
- 输入音频固定为 16 kHz 单声道；输出语音为 24 kHz；官方流式示例按每秒一块做 streaming_prefill。
- PyTorch 全精度（BF16）：需要 NVIDIA GPU，显存至少 28GB。
- 官方测速表：BF16 版解码 154.3 tok/s，首字延迟 0.6 s，显存 19.0 GB；int4 版 212.3 tok/s，首字延迟 0.6 s，显存 11.0 GB。（模型卡没写测试用的 GPU 和输入长度。）
- llama.cpp-omni / Ollama / GGUF（16 种量化尺寸）：
  - 半双工语音（相当于听写）：Apple M3/M4/M5 + 16GB 内存，或 NVIDIA 12GB 显存。
  - 全双工流式：M4 Max + 24GB，或 NVIDIA 12GB。
- vLLM-Omni 用的是三段式结构：Thinker（理解）+ Talker（说话）+ Code2Wav（语音合成）。单 GPU 布局需要“大显存 GPU”，推荐用 2 块 GPU。对外提供 OpenAI Realtime 和 /v1/chat/completions 两种接口。

### 还不清楚的
- 纯 CPU 下的速度、M 系列芯片上的实际 tok/s、每段音频的 ASR 延迟、各种 GGUF 的具体文件大小：没有找到官方数字，需要自己实测。

### 对应用架构的影响（要求更高的部分）
1. **需要一个常驻的模型服务进程**（llama-server / Ollama / vLLM），由 Tauri 作为 sidecar 管理：负责启动、健康检查、空闲时卸载。模型加载慢、占用显存多，不能每次听写都重新加载。
2. **音频管线**：采集后统一转成 16k 单声道 PCM 再送进模型。不需要 Typeless 那种 Opus 上传压缩。可以加 VAD 和按块流式输入，降低首字延迟。
3. **图像上下文**：全模态模型可以直接看截图，替代读取“可见文本”。但截图更敏感、图像 token 多、延迟高，所以默认应关闭，只截焦点窗口，并且要支持黑名单。
4. **内存压力**：int4 版约 11GB 显存，用户同时开 IDE、浏览器会很吃紧。需要支持空闲卸载、显存检测和自动降档。
5. **并发**：桌面上基本只有一个人用，串行队列就够了。不需要 TTS，就把 Talker 和 Code2Wav 关掉，能省显存。

### 方案对比
| | (a) Whisper/SenseVoice + 小文本模型 | (b) 全模态端到端 |
|---|---|---|
| 资源 | ASR 很轻，文本模型可选 0.5–8B | 9B 起步，int4 版约 11GB |
| 延迟 | 两段串行，但每段都快，也能只做 ASR 不润色 | 一次调用，首字延迟 0.6 s（官方数字，测试条件不明） |
| 质量 | 词典热词可以直接注入 ASR 的提示里 | 语音和语境结合得好，能同时用截图 |
| 可替换性 | 各组件可以单独升级或换掉 | 绑定一个模型 |
| 成熟度 | whisper.cpp / sherpa-onnx 很成熟 | llama.cpp-omni 刚出来不久 |

### 建议的硬件分档
- **只有 CPU 的笔记本**：(a) whisper.cpp small/base 或 SenseVoice-Small + 1–3B 文本模型（可选），也可以接用户自己的 OpenAI 兼容接口。不建议跑全模态。
- **Mac M 系列 16GB**：默认用 (a)（whisper large-v3-turbo + 3–4B 模型）。M3 及以上可以选装全模态 GGUF 做半双工，这是官方给的最低配置。
- **NVIDIA 8GB**：(a)。**NVIDIA 12GB**：可以跑 (b) 的 int4/GGUF（官方最低要求）。
- **24GB（RTX 3090）**：(b) 用 int4/AWQ 很宽裕，BF16 的 19GB 也装得下（但官方说 PyTorch 需要 28GB，用 vLLM 是否可行要实测）。也可以 (a)+(b) 混合：ASR 专门出原文，全模态负责润色、问答和看图。
- 结论：MVP 用 (a) 作为默认后端，把 (b) 作为可插拔的后端（接 OpenAI 兼容的 chat/realtime 接口）。

## 2. 全部轨迹数据留在本地

### Typeless 现在哪些数据上云（见 REPORT.md）
- 录音（Opus）+ 模式 + 语言 → api.typeless.com/ai/voice_flow，返回 refined_text。
- audio_context：焦点应用、窗口标题、域名、输入框前后文、选中文本、可见文本。上传前做信封加密，但服务端能解密。
- 遥测：Mixpanel（经 /app/metrics_mp 转发）、Sentry、内存上报。敏感域名黑名单由服务端下发。
- 本地存储：typeless.db（history 表里有 audio、audio_context、edited_text）、Recordings/、tracking_edit.log。

### 开源版：可以做到 100% 本地
- 存储：SQLite + SQLCipher（密钥存在系统钥匙串里），表包括 recordings / transcripts / refinements / context_snapshots / edits / dictionary / usage_events。音频文件单独加密存放。
- 保留期限：可配置（比如音频 7 天、文本永久），一键清空，导出为 JSON 或 zip。
- 上下文快照、截图默认关闭，按应用开关，密码框一律不采集。
- 修改追踪只在本地用来自动学习词典。

### 仍然需要联网的地方（都要可关闭、可显示）
- 首次下载模型（HuggingFace/镜像，校验哈希；也支持离线导入）。
- 检查应用更新（签名验证，可关闭）。
- 可选的云端兜底（用户自己的 API Key，每次调用都有明确提示）。

### 注意事项
- 本地个性化：先用词典和热词、few-shot 改写示例（从 edits 里来）做 RAG，成本低、效果好。LoRA 微调要有 GPU，适合放在 3090 档作为可选功能。
- 多设备同步：只做端到端加密（比如 age/libsodium 加密后放进用户自己的 WebDAV/S3/Syncthing），服务端看不到明文。
- 遥测：默认关闭，用户主动开启，只传匿名计数。崩溃报告需要用户手动确认才发送。
- 这些数据就是第 3 个问题（个人知识库）的数据基础。
