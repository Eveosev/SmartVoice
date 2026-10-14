# smartvoice-audio

**职责 / Responsibility:** 麦克风采集，统一输出 **16 kHz 单声道 16-bit PCM**。用 `cpal` 按设备原生格式录音，停止时线性重采样并下混。提供 WAV 读写与设备枚举。

**里程碑 / Milestone:** **M1**

```rust
let mut cap = AudioCapture::new();
cap.start_on(Some("Built-in Microphone"))?;
let chunk = cap.stop()?;
```
