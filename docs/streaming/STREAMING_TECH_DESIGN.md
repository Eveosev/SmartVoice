# SmartVoice 边说边出字 · 技术方案

> 状态：已确认（2026-10-21，Payne）。决策已折入正文；文末附录保留决议原文，与正文冲突时以正文为准。  
> 日期：2026-10-21（Asia/Shanghai）  
> 基线：`Eveosev/SmartVoice` main @ `08d892f`（现状见 [CURRENT_PIPELINE.md](CURRENT_PIPELINE.md)）  
> 主路径：sglang-omni（MLX）+ Qwen3-ASR **原生流式**。whisper 滚动伪流式只在 sglang-omni 不可用或未安装时作备选。  
> 说明：文中所有延迟、耗时、占用数字均为**设计目标**，不是实测值。早期草图已并入本文，不再另存一份以 whisper 为先的计划。  
> 上游接口的字段、默认间隔和源码位置在里程碑 1 的第一刀（M1-1）核对后写入 [SGLANG_OMNI_STREAM_API.md](SGLANG_OMNI_STREAM_API.md)。本文只锁定要用的那条接口，不把 HTTP 短窗或 SSE 整文件上传当成边说边出字。

---

## 1. 目标与非目标

### 1.1 目标

1. 按住热键开口后，录音浮窗**即时显示识别文字**。主路径走 sglang-omni（MLX）上 Qwen3-ASR 的原生流式接口；该运行时不可用或未安装时，退到本地 whisper 滚动伪流式。两条路径共用同一套三层文本。
2. 文本分三层：**partial**（最新猜测）、**tentative**（暂定，回看窗口内可被后文修订）、**final**（松手后整段终态）。
3. **后文可以纠正前文**：在回看窗口（默认 8 s，或到上一次长停顿）内，连续 2 次一致的新结果可替换旧文本，改动处淡入。
4. **粘贴只用 final**：松手后用主模型 + 会话热词对整段重识别，再走 KB 阶段 B →（可选）润色 → 粘贴。
5. KB 说话中只做**阶段 A**（收集候选、更新热词），**不改写浮窗正文**；修订后按新文本重算。
6. 每个能力都能在设置里关；后端不支持流式时自动退回批量，并在设置页和浮窗提示。
7. 顺带修复审计发现的问题：whisper 每次重建 context、`asr_warmup` 无效、`audio://level` 从未发出、只在 stop 时 resample。

### 1.2 非目标（本期）

- 把 partial / tentative 实时键入目标输入框。
- 对每个 partial 跑 LLM 润色。
- 把云端或局域网的实时通道当作默认路径。LAN/云要等服务端提供原生流式接口后再接；**不做** HTTP 短窗伪流式（反复上传 lookback WAV）。
- 真 VAD 模型（Silero 等）。本里程碑只用能量门 v0。sglang-omni 原生 MLX 的实时会话不接受服务端 VAD，语音起止由客户端能量门判断。
- 新增专用取消键。Esc 方案暂缓，取消交互的完整设计仍待定。本里程碑只做两件事：极短按压或全程无有效语音时自动丢弃；浮窗上的 × 按钮（浮窗保持可拖动）。
- 点按模式缺陷不在非目标里：热键线程忽略 `hold_to_talk=false`、松开即结束，在 M1-1 修复。

---

## 2. 现状与目标架构

### 2.1 现状（批量）

```mermaid
flowchart LR
  P[Press] --> HW[select_hotwords] --> CAP[cpal 缓冲 f32]
  CAP --> R[Release]
  R --> RS[stop 时 resample 16k]
  RS --> ASR[whisper 新建 context<br/>整段 full]
  ASR --> KB[retrieve 单阶段 phase=2]
  KB --> RW[apply_rewrite]
  RW --> L{llm_enabled}
  L -->|是| POL[polish 非流式]
  L -->|否| OUT
  POL --> OUT[文本]
  OUT --> INJ[剪贴板 + Cmd+V]
```

### 2.2 目标（流式）

```mermaid
flowchart TD
  P[Press] --> HW[select_hotwords] --> SS[StreamSession::start]
  SS --> CAP[cpal 回调 → 实时 resample → RingBuffer 16k]
  CAP --> LV[audio://level 节流 30Hz]
  CAP --> VAD{能量门 v0}
  VAD -->|语音| SCH[窗口调度 hop=400ms]
  SCH --> DEC[解码：sglang-omni 原生流<br/>不可用时 whisper 滚动备选]
  DEC --> ALN[对齐器 StableAligner]
  ALN --> EV[dictation-partial<br/>partial/tentative/修订范围]
  ALN -->|tentative 变化| KBA[KB 阶段 A：候选池]
  KBA -->|热词差量| SCH
  R[Release] --> FIN[整段终态重识别<br/>主模型 + 会话热词]
  FIN --> MRG[与流式结果对齐，记录差异]
  MRG --> KBB[KB 阶段 B：retrieve + rewrite]
  KBB --> PM{polish_mode}
  PM -->|end_only| POL[整段润色 + validate]
  PM -->|off| OUT
  POL --> OUT[final]
  OUT --> FEV[dictation-final] --> INJ[粘贴]
  X[浮窗 × / 极短或无语音] --> CAN[丢弃会话 不粘贴]
```

---

## 3. 时序图

### 3.1 正常会话

```mermaid
sequenceDiagram
  actor U as 用户
  participant W as dictation worker
  participant S as StreamSession
  participant D as Decoder 线程
  participant K as KB 阶段 A
  participant O as 浮窗
  U->>W: Press
  W->>S: start(hotwords)
  W->>O: dictation-state listening
  loop 每 hop（有语音时）
    S->>D: DecodeJob(lookback+新音频, hotwords)
    D-->>S: Hypothesis
    S->>S: StableAligner.update
    S->>O: dictation-partial
    opt tentative 有增量
      S->>K: on_stable_fragment
      K-->>S: hotword delta
    end
  end
```

### 3.2 后文修订前文

```mermaid
sequenceDiagram
  participant D as Decoder
  participant A as StableAligner
  participant O as 浮窗
  D-->>A: hyp#5 "今天通付微电发布"
  A->>O: tentative "今天通付" partial "微电发布"
  D-->>A: hyp#6 "今天通富微电发布了"
  A->>A: 冲突段 [2,4) 新值 "通富微电" 计数 1/2，不替换
  D-->>A: hyp#7 "今天通富微电发布了三季"
  A->>A: 计数 2/2 且在回看窗口内 → 替换
  A->>O: dictation-partial revisions=[{2..4 → "通富微电"}]
  O->>O: 修订处淡入高亮
```

### 3.3 松手定稿

```mermaid
sequenceDiagram
  actor U as 用户
  participant W as worker
  participant S as StreamSession
  participant M as 主模型
  participant KB as KB 阶段 B
  participant L as LLM
  participant I as inject
  U->>W: Release
  W->>S: finish()
  S->>S: 取消排队中的草稿解码
  W-->>U: dictation-state finalizing
  S->>M: 整段 PCM + 会话热词 + 阶段 A 候选
  M-->>S: final transcript
  S->>KB: retrieve(final, prior=候选池)
  KB-->>S: rewrite + inject_cards
  opt polish_mode=end_only 且 llm_enabled
    S->>L: polish
    L-->>S: text → validate_polish
  end
  S->>I: insert_text(final)
  W-->>U: dictation-final + state idle
```

### 3.4 后端不支持流式（回退批量）

```mermaid
sequenceDiagram
  participant W as worker
  participant B as BackendManager
  participant O as 浮窗
  W->>B: caps(asr)
  B-->>W: StreamCap::None（LAN/云在有原生流式接口之前都是 None）
  W->>O: dictation-state recording + notice "当前后端不支持边说边出字"
  Note over W: 只缓冲音频，不做 HTTP 短窗
  W->>B: Release 后 dictate(整段) — 与现网一致
```

用户自填 `api_url` 的后端不可达时沿用 [BACKEND_DESIGN.md](../BACKEND_DESIGN.md)：浮窗警告（服务名 + 地址 + 原因）；降级到本地 whisper **必须用户确认**（`fallback_policy=ask`）。不可达不会静默改走本地流式。

### 3.5 取消

```mermaid
sequenceDiagram
  actor U as 用户
  participant W as worker
  participant S as StreamSession
  alt 显式取消（本里程碑就做）
    U->>W: 点浮窗 ×
    W->>S: cancel()
  else 自动丢弃（本里程碑就做）
    W->>S: Release 且（时长很短且无有效语音，或全程无语音）
  end
  S->>S: 停采集、丢弃队列、清候选池
  W-->>U: 提示后回到 idle（不写历史、不粘贴）
```

不新增 Esc 或其他专用取消键。已粘贴的文本用目标 App 自己的 Cmd+Z 撤销。取消交互还要不要别的入口，仍待定，不在本里程碑实现。

---

## 4. StreamSession 状态机

```mermaid
stateDiagram-v2
  [*] --> Idle
  Idle --> Listening: Press
  Listening --> Streaming: 能量门检测到语音 ≥ min_speech_ms
  Listening --> Finalizing: Release
  Streaming --> Streaming: 每 hop 解码 / 修订
  Streaming --> Finalizing: Release
  Listening --> Cancelled: 浮窗 × / 无语音松开
  Streaming --> Cancelled: 浮窗 ×
  Finalizing --> Polishing: polish 开启
  Finalizing --> Done: polish 关闭
  Polishing --> Done
  Finalizing --> Error: 主后端失败
  Error --> Finalizing: 用户确认降级本地
  Error --> Idle: 放弃（录音已暂存）
  Done --> Idle
  Cancelled --> Idle
```

`DictationPhase` 扩展：`Listening`、`Streaming`、`Finalizing`、`Polishing`、`Cancelled`；旧值 `Recording`/`Transcribing` 保留作批量路径兼容（前端 normalize 两套映射）。

---

## 5. 音频：环形缓冲与能量门 v0

### 5.1 现状问题

`AudioCapture` 只在 `stop()` 时把 f32 缓冲 resample 成 16 kHz，说话中拿不到可用 PCM。

### 5.2 改法

- cpal 回调中做**增量**下混 + 线性重采样（保留上一块尾部样本保证连续），写入 `PcmRing`（16 kHz i16）。
- `PcmRing` 保存整段（松手终态需要），按会话上限 `max_session_s`（默认 300 s）截断并提示。
- 回调里只做拷贝与轻量计算，不加锁阻塞：单生产者单消费者无锁队列（如 `rtrb`），消费者线程写入 `PcmRing`。

```rust
pub struct PcmRing { samples: Vec<i16>, rate: u32 /*16000*/ }
impl PcmRing {
    pub fn len_ms(&self) -> u64;
    pub fn slice_ms(&self, start_ms: u64, end_ms: u64) -> &[i16];
    pub fn all(&self) -> &[i16];
}
pub struct AudioFrame { pub t0_ms: u64, pub pcm: Vec<i16> } // 20 ms
```

### 5.3 能量门 v0（替代 `VoiceActivity` stub）

- 20 ms 帧算 RMS（dBFS）；噪声底用最近 1 s 最低 10% 分位的滑动估计。
- 语音：`rms > noise + vad_margin_db`（默认 9 dB）连续 ≥ `stream_min_speech_ms`（默认 280）。
- 静音：低于门限持续 ≥ `commit_silence_ms`（默认 450）→ 发 `SpeechEnd`，作为「短停顿」；≥ `long_pause_ms`（默认 1200）→ 「长停顿」，用于回看锁定边界。
- 输出 `VadEvent::{SpeechStart{t_ms}, SpeechEnd{t_ms, pause_ms}}`；同时给 `audio://level` 提供归一化 0..1 电平（30 Hz 节流）。
- B3 接入正式 VAD 时只替换 `VoiceDetector` 实现。

```rust
pub trait VoiceDetector: Send {
    fn push(&mut self, frame: &AudioFrame) -> Option<VadEvent>;
    fn level(&self) -> f32; // 0..1
}
pub struct EnergyGate { margin_db: f32, min_speech_ms: u32, short_pause_ms: u32, long_pause_ms: u32, /* … */ }
```

---

## 6. 窗口与回看解码

### 6.1 参数（默认，均可在高级设置改）

| Key | 默认 | 说明 |
|---|---|---|
| `stream_hop_ms` | 400 | 两次解码间隔 |
| `stream_window_ms` | 1200 | 新音频最小窗；不足时等待 |
| `stream_lookback_ms` | 8000 | 左上下文上限 |
| `stream_min_speech_ms` | 280 | 首次解码前最少语音 |
| `partial_min_interval_ms` | 200 | 浮窗刷新节流 |
| `stream_revision_confirm` | 2 | 修订需连续一致次数 |

### 6.2 解码窗口

每次解码的音频区间：

```
lock_ms   = 软锁定边界（见 §7.4）
start_ms  = max(lock_ms, now_ms - stream_lookback_ms)
end_ms    = now_ms
audio     = ring.slice_ms(start_ms, end_ms)
prompt    = 已锁定文本尾部(≤ 64 token) + 会话热词 prompt_suffix
```

- 已锁定部分不重解码，只作为文本 prompt 给模型上下文（whisper `initial_prompt`）。
- 解码结果只覆盖 `[start_ms, end_ms)` 对应的文本区段；对齐器负责与已有 tentative 合并。
- **单解码队列**：同一时刻只跑一个草稿解码；新任务到来时若上一个未完成，丢弃排队中的旧任务（保留最新），避免积压。
- 无语音（Listening 或长停顿中）不发起解码。

### 6.3 草稿模型（只给 whisper 备选路径）

原生流式不使用 whisper 草稿。只有退到 `RollingWhisperStream` 时才用：

- `stream_draft_model` 默认 `whisper-base`。允许额外下载。用户在本机 Mac 上**第一次打开**「边说边出字」时，走模型页已有的下载与校验；下载完成前不启伪流式。
- 用户拒绝下载时，备选路径改用当前主模型出字，并在设置里写明。
- 松手终态永远用主模型，不用草稿模型。

---

## 7. 稳定前缀与修订对齐算法

### 7.1 数据模型

```rust
pub struct TextLayers {
    pub locked: String,      // 软锁定：超出回看窗口，仅终态可改
    pub tentative: String,   // 暂定：回看窗口内可修订
    pub partial: String,     // 最新猜测尾部
    pub revisions: Vec<Revision>, // 本次更新中被替换的区段（相对 locked+tentative）
}
pub struct Revision { pub start: usize, pub end: usize, pub old: String, pub new: String } // 字符索引

struct Pending { span: (usize, usize), new: String, count: u8 }

pub struct StableAligner {
    locked: Vec<Unit>, tentative: Vec<Unit>, partial: Vec<Unit>,
    last_hyp: Vec<Unit>,         // 上一次本区段解码结果
    pending: Vec<Pending>,
    confirm: u8,                 // stream_revision_confirm
    lock_ms: u64,
}
pub struct Unit { pub text: String, pub t_ms: Option<u64> } // 中文按字，英文按词
```

### 7.2 切分单元

- 中文：按字（`is_han`）；英文/数字：按词（与 `kb::matcher::windows_for` 同规则）；标点单独一个单元，但对齐时**忽略标点与大小写**（比较用归一化键，显示用原文）。
- whisper 段时间戳粗略映射到单元，用于回看锁定。

### 7.3 每次更新

```text
fn update(hyp_units, region_start_ms):
    # hyp 覆盖从 region 起点开始的文本；对应 old = tentative+partial
    old = tentative ++ partial
    # 1) 扩展前缀：hyp 与 last_hyp 的最长公共前缀（LCP，按归一化键）
    agree = lcp(hyp, last_hyp)
    # 2) 与 old 做编辑对齐（Myers diff / Levenshtein 回溯），得到操作序列
    ops = align(old, hyp)        # equal / replace / insert / delete
    new_tentative = []
    for op in ops within hyp[0..agree]:
        if op.equal: keep old 单元
        elif op 落在 old.tentative 范围 (修订候选):
            p = pending.find_or_insert(op.span_in_old, op.new_text)
            if p.new == op.new_text: p.count += 1 else p.reset(op.new_text)
            if p.count >= confirm: apply replacement; emit Revision; drop p
            else: keep old 单元
        else:  # 落在 old.partial 或新增尾部
            take hyp 单元（升为 tentative，因为两次一致）
    tentative = new_tentative
    partial   = hyp[agree..]
    # 3) 清理：old 中已不存在的 pending 区段删除；未被本次结果再次提出的 pending 计数清零
    last_hyp = hyp
```

要点：

- **升 tentative**：某前缀在相邻两次 hyp 里一致（LCP）即升级，等价于「连续 2 次一致」。
- **修订 tentative**：必须同一区段同一新值连续 `confirm` 次出现才替换；中间结果不同则重置计数，防止来回跳。
- **删除**：模型后续不再输出某段（幻觉回收）也按 delete 计数确认后删除。
- 每次输出的 `revisions` 用于前端淡入。

### 7.4 回看锁定

```text
on VadEvent::SpeechEnd{pause_ms >= long_pause_ms} or 句末标点:
    candidate_lock = 停顿起点对应的单元位置
lock if (now_ms - unit.t_ms) > lookback_ms or 单元在 candidate_lock 之前:
    move tentative[..k] -> locked; lock_ms = 对应时间
```

锁定后：不再参与解码与修订；只有终态可以改。

### 7.5 与终态合并

```text
fn merge_final(final_text, layers):
    stream = locked ++ tentative ++ partial
    diff = align(stream, final_units)
    record stats: 修订字数、终态与流式差异率（只入本地日志，便于调参）
    return final_text   # 粘贴以终态为准，不做投票
```

浮窗在 Finalizing 结束时用终态替换显示；差异处同样淡入。

### 7.6 单元测试用例（必须覆盖）

| 用例 | 输入序列 | 期望 |
|---|---|---|
| 前缀增长 | "今天" → "今天通" → "今天通富" | tentative 逐步增长，无 revision |
| **后文纠正前文** | "今天通付" → "今天通付微电发布" → "今天通富微电发布了" → "今天通富微电发布了三季" | 第 3 次只计数 1/2；第 4 次替换 "通付"→"通富"，revisions 含 [2,4) |
| 来回跳不替换 | "通付"/"通富"/"通付"/"通富" 交替 | 不替换（计数不断重置） |
| 超出回看 | 修订落在 lock 之前 | 不替换，留给终态 |
| 标点/大小写差异 | "pilotdeck，" vs "PilotDeck" | 视为 equal，不产生 revision |
| 中英混合 | "用 Pilot Deck 打开" → "用 PilotDeck 打开" | 词级对齐，确认后合并 |
| 幻觉删除 | 尾部 "谢谢观看" 后续不再出现 | 2 次确认后删除 |
| 空结果 | hyp 为空 | 保持原状 |
| 终态覆盖 | 流式 "通付"，终态 "通富微电" | merge_final 返回终态 |

---

## 8. Whisper context 常驻与预热修复

现状：`WhisperCppBackend::run` 每次 `WhisperContext::new_with_params`；`WhisperInProc::prepare` 是空操作；`asr_warmup` 未生效。

改法：

```rust
pub struct WhisperRuntime {
    ctx: Arc<WhisperContext>,           // 按模型路径缓存，切换模型时重建
    final_state: Mutex<WhisperState>,   // 终态专用
    draft_state: Mutex<WhisperState>,   // 草稿专用（同 ctx 或草稿模型 ctx）
}
```

- `prepare(reason)`：加载 ctx 并创建 state；`asr_warmup=true` 时在**应用启动后**与**模型切换后**后台执行（不阻塞 UI），并在 Press 时若尚未就绪立即触发。
- 预热跑一次 0.5 s 静音推理，让内核/Metal 编译完成。
- `unload`：释放 ctx/state（模型页「停止」）。
- 草稿与终态共享 ctx 时用两个 state；线程数：草稿 `min(4, n)`，终态 `min(8, n)`，避免草稿解码拖慢终态。
- 松手时先取消草稿任务再跑终态。

---

## 9. AsrStream trait 与能力协商

### 9.1 能力

```rust
pub struct AsrCaps {
    pub hotwords: bool,
    pub prompt: bool,
    pub languages: Vec<String>,
    pub stream: StreamCap,          // 由 bool 扩为枚举（serde 兼容旧 bool）
}
pub enum StreamCap {
    None,          // 只能批量。LAN/云在服务端提供原生流式之前保持 None
    Rolling,       // 本地 whisper 重叠窗重解码（备选）
    Native,        // sglang-omni MLX + Qwen3-ASR 的 /v1/realtime
}
```

### 9.2 Trait

```rust
pub struct StreamConfig {
    pub language: Option<String>,
    pub hotwords: Vec<String>,
    pub prompt_suffix: String,
    pub hop_ms: u32, pub window_ms: u32, pub lookback_ms: u32,
}
pub struct Hypothesis {
    pub region_start_ms: u64,
    pub units: Vec<Unit>,
    pub is_final: bool,
    pub model: String,
    pub decode_ms: u64,
}

#[async_trait]
pub trait AsrStream: Send {
    async fn push(&mut self, frame: &[i16], t0_ms: u64) -> Result<(), BackendError>;
    async fn poll(&mut self) -> Result<Option<Hypothesis>, BackendError>;
    fn update_hotwords(&mut self, delta: &HotwordDelta);
    async fn cancel(&mut self);
}

pub trait AsrBackend {
    // 既有方法不变 …
    fn open_stream(&self, cfg: StreamConfig) -> Result<Box<dyn AsrStream>, BackendError> {
        Err(BackendError::unsupported("stream"))
    }
}
```

实现：

| 实现 | StreamCap | 说明 |
|---|---|---|
| `NativeOmniStream` | Native | **主路径**。连接本机 sglang-omni MLX 的 WebSocket `/v1/realtime`，推 16 kHz PCM16，收同一 `segment_id` 的整段替换（`is_final=false` 可修订，`is_final=true` 锁定该段）。客户端能量门决定何时 `input_audio_buffer.commit` |
| `RollingWhisperStream` | Rolling | **备选**。sglang-omni 未安装或起不来时，用常驻 whisper context 按 §6 做重叠窗 |
| 批量适配 | None | 不打开流。LAN/云、以及两个本地引擎都不可用时，Release 走 `dictate` |

没有 `RollingHttpStream`。不为 LAN/云做 HTTP 短窗。

### 9.3 原生接口要守的约束

M1-1 对照上游仓库把字段钉死。设计上已经确定、实现不得另起协议的有：

- 边说边出字用 WebSocket `/v1/realtime`，不用 `POST /v1/audio/transcriptions` 的 `stream=true`。后者要等整段上传完才返回，不是开口即出字。
- 会话是手动轮次：`turn_detection` 为空。不要发 `server_vad`，原生 MLX 会话会拒绝。
- 音频是小端 PCM16、单声道、16 kHz，base64 放在 `input_audio_buffer.append`。
- 松手时 `input_audio_buffer.commit`，再 `transcription.done`，用 `transcription.completed` 的文本对齐终态；粘贴仍以主模型整段终态为准（§7.5）。
- 部分结果是**整段替换**，不是只追加的 delta。对齐器按替换来做修订，不要假设 token 只会变长。
- `GET /health` 用来判断 sidecar 是否就绪。用户自填的远程 `api_url` 不可达时只警告，降级须确认，不把远程 HTTP 转录伪装成流式。

### 9.4 协商流程

```text
if !settings.streaming_asr { Batch }
else if 本机 sglang-omni 就绪 && caps 含 Native { Native }
else if 本地 whisper 可用 { Rolling }
else { Batch，浮窗提示「当前后端不支持边说边出字，松开后识别」 }
```

会话开始时冻结这次选择。说话中切换后端或模型，下次会话再生效。`streaming_asr=false` 时行为与现在的批量路径一致。

---

## 10. KB：SessionCandidatePool 与阶段 A

### 10.1 结构

```rust
pub struct SessionCandidatePool {
    hits: HashMap<String /*card_id*/, PoolEntry>,
    version: u64,
}
pub struct PoolEntry { pub card_id: String, pub best_score: f32, pub spans: Vec<(usize, usize)>, pub seen: u32 }
pub struct HotwordDelta { pub add: Vec<String>, pub remove: Vec<String> }

impl RetrievalPipeline {
    /// 已存在的空壳改为真实实现。不改写文本。
    pub fn on_stable_fragment(&mut self, text: &str, range: (usize, usize), pool: &mut SessionCandidatePool) -> HotwordDelta;
    /// 修订后在受影响区段重算
    pub fn recompute_range(&mut self, full_tentative: &str, changed: (usize, usize), pool: &mut SessionCandidatePool) -> HotwordDelta;
    /// 阶段 B：接受候选池作为 prior
    pub fn retrieve_with_prior(&self, tr: &Transcript, ctx: &ContextSnapshot, prior: &SessionCandidatePool) -> RetrievalOutcome;
}
```

### 10.2 规则

- 触发：tentative 有新增或修订时（不对 partial 跑）；节流：同一会话两次之间 ≥ 300 ms。
- 匹配：复用 `normalize_text` + `find_exact` + `find_fuzzy`，只扫「变化区段 ± 8 字」窗口，避免全量。
- 修订：`recompute_range` 删除落在被改区段的旧 span，重新匹配，`seen` 归零的条目移除。
- 热词差量：候选池 Top-N 新卡名加入后续窗口 prompt；总热词仍受 `compose_whisper_prompt` token 预算裁剪。
- **不改写浮窗正文**；可选 `kb_stream_rewrite_high_only`（默认关）只影响浮窗显示，不影响终态逻辑。
- 阶段 B：`retrieve_with_prior` 对池中卡给小幅加分（建议 +0.05，可调），最终以阶段 B 分级为准；`retrieval_log` 中阶段 A 条目 `phase=1`，阶段 B `phase=2`（字段已预留）。
- `kb_stream_phase_a = auto | always | never`；`auto` 在低端机（例如非 Apple Silicon 或草稿解码持续超过 hop）时关闭。

预算目标：阶段 A 单次 < 15 ms（目标）。

---

## 11. 润色模式

| `polish_mode` | 行为 | 默认 |
|---|---|---|
| `end_only` | 松手后对终态+KB 文本润色一次（现网行为） | ✔ |
| `debounce` | 说话中对**已锁定**段落在静音 800 ms 后做轻量润色，仅用于浮窗显示；松手仍以终态整段润色为准 | 里程碑 1 之后，默认关 |
| `off` | 不润色 | — |

- 总开关仍是 `llm_enabled`；`polish_mode` 只在其开启时生效。
- `debounce` 请求必须可取消（用户继续说话或修订触发作废），且只对 locked 段，避免与修订冲突。
- 校验沿用 `validate_polish`；超时沿用 `polish_timeout_secs`。
- 可选：润色请求 `stream:true` 让浮窗显示润色进度（里程碑 1 之后，可关）。

---

## 12. 事件与 JSON Schema

### 12.1 `dictation-state`（扩展）

```json
{
  "phase": {"kind": "listening|streaming|finalizing|polishing|cancelled|idle|recording|transcribing|downloading"},
  "session_id": "uuid",
  "stream_mode": "native|rolling|batch",
  "notice": "stream_unsupported|stream_network_slow|null",
  "last_text": null, "error": null, "hotkey_ok": true, "applied_cards": []
}
```

### 12.2 `dictation-partial`

```json
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "title": "dictation-partial",
  "type": "object",
  "required": ["session_id", "seq", "locked", "tentative", "partial"],
  "properties": {
    "session_id": {"type": "string"},
    "seq": {"type": "integer", "description": "单调递增，前端丢弃乱序"},
    "locked": {"type": "string"},
    "tentative": {"type": "string"},
    "partial": {"type": "string"},
    "revisions": {
      "type": "array",
      "items": {
        "type": "object",
        "required": ["start", "end", "new"],
        "properties": {
          "start": {"type": "integer", "description": "字符偏移，基于 locked+tentative"},
          "end": {"type": "integer"},
          "old": {"type": "string"},
          "new": {"type": "string"}
        }
      }
    },
    "candidates": {"type": "array", "items": {"type": "string"}, "description": "阶段 A 命中卡名，仅调试/角标"},
    "elapsed_ms": {"type": "integer"},
    "model": {"type": "string"}
  }
}
```

示例：

```json
{"session_id":"7f…","seq":7,"locked":"","tentative":"今天通富微电发布了","partial":"三季",
 "revisions":[{"start":2,"end":4,"old":"通付","new":"通富微电"}],"candidates":["通富微电"],"elapsed_ms":3200,"model":"whisper-base"}
```

### 12.3 `dictation-final`

```json
{
  "title": "dictation-final",
  "type": "object",
  "required": ["session_id", "text", "source", "injected"],
  "properties": {
    "session_id": {"type": "string"},
    "history_id": {"type": "string"},
    "transcript": {"type": "string", "description": "终态 ASR 原文"},
    "text": {"type": "string", "description": "粘贴文本"},
    "source": {"enum": ["asr", "kb", "polish"]},
    "injected": {"type": "boolean"},
    "applied_cards": {"type": "array", "items": {"type": "string"}},
    "stream_diff_chars": {"type": "integer", "description": "流式显示与终态差异字数（本地统计）"},
    "timings": {"type": "object", "properties": {"final_asr_ms": {"type": "integer"}, "kb_ms": {"type": "integer"}, "polish_ms": {"type": "integer"}, "total_ms": {"type": "integer"}}}
  }
}
```

### 12.4 `audio://level`

```json
{"title": "audio://level", "type": "number", "minimum": 0, "maximum": 1, "description": "归一化电平，≤30Hz，仅录音中发送"}
```

（overlay 已在监听该事件，保持 number 负载以兼容。）

---

## 13. Rust 签名汇总（core）

```rust
pub enum StreamMode { Native, Rolling, Batch }

pub struct StreamSession {
    id: Uuid,
    mode: StreamMode,
    ring: Arc<Mutex<PcmRing>>,
    vad: Box<dyn VoiceDetector>,
    stream: Option<Box<dyn AsrStream>>,
    aligner: StableAligner,
    pool: SessionCandidatePool,
    hotwords: HotwordSet,
    started: Instant,
    seq: u64,
}

pub trait SessionSink: Send + Sync {
    fn state(&self, s: &UiState);
    fn partial(&self, p: &PartialEvent);
    fn level(&self, v: f32);
    fn final_(&self, f: &FinalEvent);
}

impl Engine {
    pub fn begin_dictation(&mut self, sink: Arc<dyn SessionSink>) -> Result<(), CoreError>;
    pub fn finish_dictation(&mut self, on_download: impl FnMut(u64, Option<u64>)) -> Result<DictationOutcome, CoreError>;
    pub fn cancel_dictation(&mut self) -> Result<(), CoreError>;
}
```

线程模型：

- 采集回调 → 无锁队列 → `stream-feeder` 线程（写 ring、VAD、level）。
- 主路径把 16 kHz PCM 推给 sglang-omni 的实时套接字，把 `transcription.segment` 交给对齐器。
- 备选路径用 `stream-decoder` 线程（单队列）跑 whisper 草稿解码。两条路径都经 `SessionSink` 发事件。
- **流式循环不持有 `Engine` 的全局 Mutex**：`StreamSession` 放在独立 `Arc<Mutex<…>>`，避免 UI 命令（设置页、模型页）与流式互相阻塞；KB 索引用 `Arc<MatcherIndex>` 只读快照。
- Release 仍在 dictation worker 上串行执行终态链路。

---

## 14. 设置项

| Key | 默认 | 说明 | UI |
|---|---|---|---|
| `streaming_asr` | `true`（实验） | 边说边出字总开关；关闭 = 现网批量 | 通用 / 听写 |
| `show_partial_in_overlay` | `true` | 浮窗显示 partial 灰字 | 听写 |
| `stream_revision_enabled` | `true` | 允许后文修订前文；关 = tentative 只增不改 | 高级 |
| `stream_lookback_ms` | 8000 | 回看窗口 | 高级 |
| `stream_revision_confirm` | 2 | 修订确认次数 | 高级 |
| `stream_hop_ms` / `stream_window_ms` | 400 / 1200 | 窗口 | 高级 |
| `stream_min_speech_ms` | 280 | 首包门限 | 高级 |
| `vad_margin_db` | 9 | 能量门灵敏度 | 高级 |
| `stream_draft_model` | `whisper-base` | 仅 whisper 备选路径的草稿模型；首次开启时下载 | 模型与后端 |
| `kb_stream_phase_a` | `auto` | 说话中候选池 | 词典 / 高级 |
| `kb_stream_rewrite_high_only` | `false` | 浮窗显示高置信专名替换 | 高级 |
| `polish_mode` | `end_only` | `end_only` / `debounce` / `off` | 模型与后端 · LLM |
| `asr_warmup` | `true`（已有） | 现在真正生效：whisper 常驻，以及 sglang-omni 预热 | 模型与后端 |

不增加 `cancel_key`，也不增加 `stream_remote`。取消只走自动丢弃和浮窗 ×。每个上表开关都能单独关掉。

全部 `#[serde(default)]`，旧 `settings.json` 无需迁移。

---

## 15. 分模块改动清单

| 文件 | 改动 | PR |
|---|---|---|
| `docs/streaming/SGLANG_OMNI_STREAM_API.md` | 核对 sglang-omni / Voxt 的实时接口并钉住 commit | M1-1 |
| `crates/backend/src/traits.rs`、`stream.rs` | `StreamCap`、`AsrStream`、`open_stream` 默认不支持、`negotiate_stream` | M1-1 |
| `crates/core` 的 `StreamSession` | 状态机骨架；极短 / 无语音自动丢弃判定 | M1-1 |
| `crates/audio/src/lib.rs` | 增量 resample、`PcmRing`、`EnergyGate`、电平 | M1-1 |
| `crates/hotkey` + `src-tauri` 热键线程 | `hold_to_talk=false` 改为点按切换；松开不结束 | M1-1 |
| `apps/desktop/src-tauri` | 录音中发出 `audio://level` | M1-1 |
| `crates/storage`、设置页 | 新设置键，默认可关；旧 `settings.json` 仍能读 | M1-2 |
| `BackendManager` | 协商接到会话；不支持时提示；会话中不切后端 | M1-2 |
| `crates/asr` whisper runtime | 常驻 context、双 state、`prepare` / `asr_warmup` 真加载 | M1-3 |
| `StableAligner` | 三层文本与修订，含「通付→通富微电」单测 | M1-4 |
| `RollingWhisperStream` | whisper 备选；首次开启下载 `whisper-base` | M1-5 |
| sglang-omni sidecar | 拉起 Qwen3-ASR-0.6B、`/health`、预热；不可达只警告 | M1-6 |
| `NativeOmniStream` | 按 M1-1 的协议推 PCM、收 segment | M1-7 |
| 浮窗、`dictation-partial`、样式、× 按钮 | 三层文本、修订淡入、可拖动、暖色浅色 / 深绿深色 | M1-8 |
| `crates/kb` 阶段 A | 候选池与热词差量，不改浮窗正文 | 第二批 |
| `polish_mode=debounce` | 停顿预览，默认关 | 第二批之后，可选 |

---

## 16. 性能预算（目标，未实测）

| 指标 | 目标 | 备注 |
|---|---|---|
| 开口到首批字（主路径） | ≤ 1.0 s | Apple Silicon + Qwen3-ASR-0.6B 原生流式；以 Payne 的 Mac 实测为准 |
| 开口到首批字（whisper 备选） | ≤ 1.0 s | 同一台机器、`whisper-base` 草稿；达不到就拉长 hop 或本次改松开后识别 |
| partial 刷新间隔 | 主路径跟随服务端预览；备选 ≈ hop（400 ms） | 浮窗节流 200 ms |
| 单次草稿解码 | < hop | 只约束 whisper 备选。超过则自动拉长 hop 或降为仅终态 |
| 能量门 + resample | < 1 ms / 20 ms 帧 | |
| 对齐器单次 | < 2 ms | 回看 8 s 内字符量 |
| KB 阶段 A | < 15 ms | |
| 松手到粘贴 | ≤ 批量路径 × 1.2 | 常驻 ctx 预计抵消部分开销 |
| 额外内存 | 草稿 state 一份 + PCM 环形缓冲（5 min ≈ 9.6 MB） | |

自适应：若连续 3 次草稿解码 > hop，会话内 hop ×1.5（上限 1200 ms）；仍不足则停止流式并提示「本机性能不足，松开后识别」。

---

## 17. 风险

| 风险 | 对策 |
|---|---|
| 原生运行时不可用 | 明确提示后改走 whisper 备选；备选模型未下载则本次批量。用户自填 api_url 不可达只警告，降级须确认 |
| whisper 备选算力高、风扇噪声 | 草稿模型；只在有语音时解码；单队列丢旧任务；自适应 hop |
| 修订造成文字跳动 | 确认次数 2；回看锁定；淡入不整行闪；可关修订 |
| whisper 短窗幻觉（「谢谢观看」） | 能量门过滤静音；删除也需确认；终态覆盖 |
| 终态与流式不一致让用户困惑 | 终态替换时淡入差异；粘贴前浮窗显示终态 |
| 锁竞争导致 UI 卡顿 | 流式不占 Engine 全局锁 |
| 把 HTTP 短窗误当成流式 | 不实现该路径。LAN/云保持批量，直到服务端有原生流式 |
| 会话中切后端 | 会话内冻结后端配置，新设置下次生效 |
| 长录音内存 | 300 s 上限 + 提示 |

---

## 18. 测试计划

### 18.1 单元测试

- `StableAligner`：§7.6 全部用例，**特别是「后文纠正前文」**：

```rust
#[test]
fn later_frames_correct_earlier_text() {
    let mut a = StableAligner::new(2, 8_000);
    a.update(hyp("今天通付"), 0);
    a.update(hyp("今天通付微电发布"), 0);
    assert_eq!(a.layers().tentative, "今天通付");
    let l = a.update(hyp("今天通富微电发布了"), 0);
    assert!(l.revisions.is_empty());              // 只计数 1/2
    let l = a.update(hyp("今天通富微电发布了三季"), 0);
    assert_eq!(l.revisions[0].old, "通付");
    assert!(l.tentative.starts_with("今天通富微电发布"));
}
```

- `EnergyGate`：合成正弦 + 白噪声，验证 SpeechStart/End 与 long pause。
- `PcmRing` 与增量 resample：分块结果与整段结果的误差在阈值内。
- `SessionCandidatePool`：修订后旧命中被移除；热词差量正确（第二批）。
- 设置：旧 `settings.json` 反序列化默认值（M1-2）。
- 能力协商：Native / Rolling / None × `streaming_asr` 开关。
- 热键：`hold_to_talk=false` 时松开不结束，再次按下才结束。
- 自动丢弃：无语音的松开、以及短于 300 ms 且未确认语音的松开，不进入识别。

### 18.2 集成测试

- `ScriptedStream`：按脚本吐 hypothesis，跑完整 `StreamSession`，断言事件序列（partial seq 递增、revisions、final）。M1-1 只断言骨架状态和丢弃判定，不接解码器。
- WAV 回放：用 `eval/fixtures/hello_smartvoice.wav` 和 TTS 合成的专名句子（`eval/tts`），按实时速度喂入，检查 final 与批量路径一致（M1-5 / M1-7）。
- 原生协议：用上游事件 JSON 做契约测试，不在 CI 里要求 Metal（M1-7）。
- 取消：浮窗 × 与自动丢弃都不写历史、不调用 inject。
- `streaming_asr=false` 回归：事件与历史与现网一致。
- 不写「连续 3 次 HTTP 短窗超时」的测试。这条路径不做。

### 18.3 手测（含录屏）

1. 浅色/深色各录一段浮窗出字过程（含一次「通付→通富微电」修订）。
2. 短按（< 300 ms）、长静音、浮窗 ×、拔网线后的 LAN 后端（应警告并等确认，不应短窗上传）、切换模型后立即听写。
3. 用 Activity Monitor 观察 CPU，记录实测首字延迟（填入文档，取代目标值）。

---

## 19. PR 切片与验收

文档先落库（本目录）。实现按下面的顺序**一次一个 PR**，不把整段里程碑塞进同一个改动。

### 19.1 里程碑 1：sglang-omni 流式听写

范围：sglang-omni 能拉起 Qwen3-ASR-0.6B 并预热、原生流式、whisper 常驻上下文与滚动备选、能量门、浮窗实时出字、点按模式和 `audio://level` 两个缺陷。取消只做自动丢弃和浮窗 ×。

| PR | 内容 | 验收 |
|---|---|---|
| **M1-1** | 核对 sglang-omni 原生流式接口并写入 `SGLANG_OMNI_STREAM_API.md`。`StreamCap` + `AsrStream` + `open_stream` 默认返回不支持。`negotiate_stream`。`StreamSession` 骨架（含极短 / 无语音自动丢弃判定）。`PcmRing` 与增量 resample。`EnergyGate`。录音中发出 `audio://level`。`hold_to_talk=false` 时松开不结束 | 上述单测通过。点按模式的按下/松开序列有测试。不接真实解码器，不出三层文本 UI |
| **M1-2** | 设置键全部可关，`#[serde(default)]`。协商接到会话：Native，否则 Rolling，否则批量并提示。会话中不切后端 | 旧 `settings.json` 能读。开关组合有测试。关 `streaming_asr` 与现网批量一致 |
| **M1-3** | whisper context 常驻、草稿/终态两个 state、`prepare` 与 `asr_warmup` 真的加载 | 同一次进程里第二次转写不再新建 context |
| **M1-4** | `StableAligner` 与 §7.6，重点是后文纠正前文 | 「通付→通富微电」单测通过 |
| **M1-5** | `RollingWhisperStream`。首次开启边说边出字时下载 `whisper-base`。只在 Native 不可用时使用 | 备选路径能出 partial。未下载草稿时不悄悄换一个别的流式引擎 |
| **M1-6** | 打包并拉起 sglang-omni MLX，Qwen3-ASR-0.6B 可过 `/health` 并预热。起不来只警告 | 非 Mac 的 CI 用状态机桩。用户自填 api_url 不可达仍要确认才降级 |
| **M1-7** | `NativeOmniStream` 按 M1-1 钉住的协议推 PCM、收 `transcription.segment`，把整段替换交给对齐器 | 契约测试用录下来的事件 JSON，不要求 CI 有 Metal |
| **M1-8** | `dictation-partial` / `dictation-final`。浮窗三层文本、修订淡入、可拖动、× 按钮。浅色暖色（#FFFDF8 / #FAF6EE / #C2410C）与现有深色绿色。设置页文案。松手仍走现网终态、KB、润色、粘贴 | 关总开关恢复现状。× 和自动丢弃都不粘贴、不写历史。设计稿在 `assets/` |

### 19.2 之后的批次

| 批次 | 内容 | 不包含 |
|---|---|---|
| 第二批 | KB 阶段 A（候选池、热词差量、`phase=1` 日志）；取消交互里还没定的部分；Qwen3-ASR 0.6B / 1.7B 评测 | 不把未定的取消键提前做进里程碑 1 |
| 第三批 | SQLCipher、置信度加权、断点续传、首次引导 | |
| 再往后 | TTS；LAN/云的**原生**流式 | HTTP 短窗伪流式 |

可选的 `polish_mode=debounce` 放在第二批之后，默认关，且不影响终态。

---

## 20. 设计稿

![流式浮窗三层文本（设计稿）](assets/stream_states.png)

![修订时刻：通付 → 通富微电（设计稿）](assets/revision_moment.png)

![异常与降级（设计稿）](assets/fallback_states.png)

---

## 21. 已决与仍开放

已决（详见附录，并已写进上文）：

1. 草稿模型默认 `whisper-base`，首次开启边说边出字时下载；松手终态用主模型。
2. 回看 8000 ms，修订确认 2 次。
3. 不新增取消键。本里程碑只做自动丢弃和浮窗 ×。已粘贴后用目标 App 的 Cmd+Z。
4. 点按模式缺陷在 M1-1 修。
5. 不做 LAN/云的 HTTP 短窗。主路径是 sglang-omni 原生流式，whisper 滚动是备选。
6. 排期见 §19。

仍开放，本里程碑不实现：

1. 取消交互除了自动丢弃和 × 之外，还要不要别的入口。Esc 继续暂缓。
2. 密码框里浮窗是否显示实时文字。建议不显示，M1-8 按「不显示」做，除非另有决定。
3. `overlay_enabled=false` 时是否仍在后台流式。默认不流式，省算力。
4. 终态和流式文本的差异要不要出现在历史页。只允许本地，默认先不展示。

---

## 附录：决策记录（2026-10-21，Payne）

以下为当日决议原文。上文已经按这些决议改过；若附录的旧编号（S1、S3）和正文的 M1-x 不一致，以 §19 为准。



1. **草稿模型**：允许额外下载。默认草稿模型 `whisper-base`，在用户本机 Mac 上首次开启「边说边出字」时下载（走模型页的下载与校验流程），主模型仍负责松手终态。
2. **默认参数**：回看 `stream_lookback_ms=8000`、改字确认 `stream_revision_confirm=2` 确认采用。
3. **取消**：原则是尽量减少用户主动触发，不新增专用取消键（Esc 方案暂缓）。完整取消交互仍待定。里程碑 1 只实现下面前三条里的自动丢弃和 ×；Cmd+Z 沿用目标 App，不另做机制：
   - 极短按压（如 < 300 ms）且无有效语音 → 自动丢弃，不粘贴；
   - 按住期间 VAD 全程无语音 → 自动丢弃；
   - 浮窗上的 × 按钮（浮窗本身可拖动）作为显式兜底；
   - 已粘贴后用目标 App 自带的 Cmd+Z 撤销，不另做机制。
4. **点按模式 bug**（热键线程忽略 `hold_to_talk=false`，松开即结束）：放进里程碑 1 的 M1-1。
5. **LAN/云流式**：不做 HTTP 短窗伪流式；等服务端提供原生流式接口后再接入。能力协商和回退批量放在 M1-2，不单独做短窗 PR。
6. **主路径调整**：流式主路径直接使用 sglang-omni（MLX）+ Qwen3-ASR 的原生流式接口；whisper 滚动伪流式保留为备选（sglang-omni 不可用或未安装时使用）。
7. **排期**：第一批里程碑「sglang-omni 流式听写」= B3（sglang-omni 打包 + Qwen3-ASR-0.6B 可启动 + 预热/whisper 常驻上下文）+ 原生流式 + whisper 伪流式备选 + VAD + 浮窗实时出字 + 修复点按模式与音量事件两个 bug；本文档随第一个 PR 进仓库。第二批：KB 阶段 A、取消交互、0.6B/1.7B 评测。第三批：SQLCipher/置信度加权、断点续传、首次引导。往后：TTS、LAN/云流式。
