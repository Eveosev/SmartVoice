# sglang-omni 原生流式接口（M1-1 核对）

> 核对日期：2026-10-21  
> 上游：<https://github.com/sgl-project/sglang-omni>  
> 钉住的 commit：[`ef37d93f2e12189843402d06153cc347f355977d`](https://github.com/sgl-project/sglang-omni/commit/ef37d93f2e12189843402d06153cc347f355977d)（2026-10-21T02:52:24Z，`docs: remove emojis from NPU/XPU/CPU/MUSA installation guides (#3003)`）  
> 这是核对时 `main` 的顶端，不是「引入该接口」的那一次提交。下面的结论都指这个树。

SmartVoice 的主路径跟着 **原生 MLX C++ 服务** 和 Voxt 连它的客户端走。不跟着 Python cookbook 里的 `server_vad`，也不跟着 Voxt 进程内的 `MLXAudioSTT`。

## 要接的服务

`sglang_omni_mlx/native/src/qwen3_asr/qwen3_asr_server.cpp` 在加载 `qwen3_asr` 时调用 `AddRealtimeHandler`。WebSocket 路径是 `/v1/realtime`，写在 `asr_service.cpp` 的 `mg_set_websocket_handler`。C++ 服务没有 Python 那条 `--enable-realtime` 开关；进程起来就挂这条路径。

同一进程还有：

| 方法 | 路径 | 作用 |
|---|---|---|
| GET | `/health` | `{"status":"healthy","running":true,"request_states":{...}}` |
| GET | `/v1/models` | OpenAI 风格的模型列表 |
| POST | `/v1/audio/transcriptions` | 整文件。`stream=true` 时先心跳，等整段解码完再发一条 `transcript.text.done` 和 `[DONE]`。**没有** `transcript.text.delta` |
| WS | `/v1/realtime` | 边说边出字用的接口 |

`stream=true` 的 SSE 要等上传结束，不能当开口即出字。HTTP 短窗也不做。

`--supervised` 时，标准输入一行 `{"command":"shutdown"}` 会停进程；标准输出是 JSON 行，`event` 为 `ready` / `failed` / `stopped`。`ready` 带 `host`、`port`、`model_name`、`server_pid`、`startup_s`。端口 `0` 由系统分配。

采样率常量是 `common/audio.h` 里的 `kSampleRate = 16000`。

源码：

- [qwen3_asr_server.cpp](https://github.com/sgl-project/sglang-omni/blob/ef37d93f2e12189843402d06153cc347f355977d/sglang_omni_mlx/native/src/qwen3_asr/qwen3_asr_server.cpp)
- [asr_service.cpp](https://github.com/sgl-project/sglang-omni/blob/ef37d93f2e12189843402d06153cc347f355977d/sglang_omni_mlx/native/src/qwen3_asr/asr_service.cpp)
- [realtime.h](https://github.com/sgl-project/sglang-omni/blob/ef37d93f2e12189843402d06153cc347f355977d/sglang_omni_mlx/native/src/qwen3_asr/realtime.h) / [realtime.cpp](https://github.com/sgl-project/sglang-omni/blob/ef37d93f2e12189843402d06153cc347f355977d/sglang_omni_mlx/native/src/qwen3_asr/realtime.cpp)
- [audio.h](https://github.com/sgl-project/sglang-omni/blob/ef37d93f2e12189843402d06153cc347f355977d/sglang_omni_mlx/native/src/common/audio.h)

## 和 cookbook 不一致的地方

[Qwen3-ASR cookbook](https://sgl-project.github.io/sglang-omni/cookbook/qwen3_asr.html) 描述的是 Python `sgl-omni serve`：可以发 `turn_detection.type = server_vad`，`transcription.segment` 里有 `audio_start_ms` / `audio_end_ms`，SSE 有 `transcript.text.delta`。

原生 MLX 的 `RealtimeSession::Handle` 不是这样：

- `session.update` 里只要 `turn_detection` 不是 `null` 或缺省，就回 `error` / `unsupported_session`，文案是 `Only manual turns are supported.`
- 服务端事件 `transcription.segment` 只有 `type`、`event_id`、`event_index`、`segment_id`、`text`、`is_final`。没有音频时间戳字段。
- SSE 不发增量 delta。

M1-7 的客户端按 C++ 服务写，不按 cookbook 的 `server_vad` 写。语音起止用 SmartVoice 自己的能量门，再决定何时 `commit`。

## 客户端事件

Voxt 的参照实现：

- [OmniRealtimeTranscriptionSession.swift](https://github.com/sgl-project/sglang-omni/blob/ef37d93f2e12189843402d06153cc347f355977d/Voxt/Voxt/Transcription/OmniRealtimeTranscriptionSession.swift)
- [OmniNativeStreamingSession.swift](https://github.com/sgl-project/sglang-omni/blob/ef37d93f2e12189843402d06153cc347f355977d/Voxt/Voxt/Transcription/OmniNativeStreamingSession.swift) 的 `qwen(runtime:language:)`

`MLXNativeLiveRuntime.swift` 走的是进程内 `MLXAudioSTT.feedAudio`，不是这条 WebSocket。后端设计已经把它排除在主路径之外。

Voxt 连接 `ws://{host}:{port}/v1/realtime?intent=transcription&model={name}`。C++ 只按路径注册，不读 query。query 可以照着发，服务端不依赖它。

| 客户端 `type` | 服务端行为 |
|---|---|
| `session.update` | `session.turn_detection` 必须缺省或为 `null`。Qwen3 会话只读取 `session.language`（经 `NormalizeLanguage`）。Voxt 还会带 `input_audio_format=pcm16`、可选 `prompt`、`chunk_ms`；Qwen3 的 `Handle` 不读后两个字段 |
| `input_audio_buffer.append` | `audio` 是 base64 的小端 PCM16。空、奇数长度、非字符串都会回 `invalid_audio`。样本按 `int16 / 32768` 变成 float |
| `input_audio_buffer.commit` | 把当前段定稿到已锁定的末端 |
| `transcription.done` | 再定稿一次，然后发 `transcription.completed`，`Handle` 返回 false，套接字结束 |
| 其他 | `invalid_event` |

默认预览节奏在 `qwen3_asr_server.cpp`：`--decode-interval-ms` 1000，`--first-decode-ms` 100，`--max-segment-seconds` 30。段超长会切开。静音（峰值 `< 1e-3`）跳过预览解码；定稿时静音段提交空字符串。

连续两次完整重解码之后，若已经有语言，下一次用「当前文本去掉末尾 5 个 token」做前缀（`kPrefixAfterRefreshCount = 2`，`kPrefixRollbackTokenCount = 5`）。没有跨段保留的 decoder KV。

## 服务端事件

预览（文本变了才发）：

```json
{"type":"transcription.segment","event_id":"evt_…","event_index":7,"segment_id":0,"text":"今天通付","is_final":false}
```

同一 `segment_id` 的下一条 **整段替换** 上一条，不是只追加 delta。`is_final:true` 之后该段不再改。`transcription.completed` 的 `text` 是各段用 `JoinTranscriptParts` 拼起来的结果（中文段之间不加空格）。

`error` 形如 `{"type":"error","error":{"type":"…","code":"…","message":"…"}}`。Voxt 收到后结束会话，不在同一条套接字上重试。断线要重连并丢掉未提交的音频。

Voxt 的 Qwen 路径在 `stop()` 里先发 `input_audio_buffer.commit`，再发 `transcription.done`。未发送的音频超过 30 秒（`16_000 * 30`）就认为服务跟不上，结束会话。

## 对 SmartVoice 的约束

- `StreamCap::Native` 表示能说这套 `/v1/realtime` 手动轮次协议。M1-1 的 `open_stream` 仍返回不支持；M1-7 再实现 `NativeOmniStream`。
- 对齐器把 `is_final:false` 的 `text` 当作可修订的假设，把 `is_final:true` 当作该段锁定。不要假设文本只会变长。
- 能量门在客户端。不要发 `server_vad`。
- 松手后的粘贴文本仍以主模型整段终态为准。`transcription.completed` 只是流式侧的收尾。
- whisper 滚动备选不走这条套接字。
