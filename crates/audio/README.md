# smartvoice-audio

**职责 / Responsibility:** 麦克风采集，统一输出 **16 kHz 单声道 16-bit PCM**。后续接入 VAD（webrtc-vad / Silero）与按块流式切片。不做云端 Opus 上传。

**里程碑 / Milestone:** **M1**（采集与提示音）；流式分块在 **M5**。

**计划依赖:** `cpal`，可选 `webrtc-vad` / ONNX Silero。

当前为可编译占位：`AudioCapture` 启停返回空 PCM。
