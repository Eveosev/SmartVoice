# SmartVoice 当前听写管线摸底（流式 ASR 改造前置）

> 仓库：`Eveosev/SmartVoice` · 分支 `main` @ `08d892f`（PR #10 已合入）  
> 日期：2026-10-21（Asia/Shanghai）  
> 范围：**只读调研**，记录流式改造前的代码。目标行为见 [STREAMING_TECH_DESIGN.md](STREAMING_TECH_DESIGN.md) 与 [STREAMING_PRD.md](STREAMING_PRD.md)。下文 §8 的问题已经关闭。

---

## 0. 一句话结论

**现状是严格的「按住录音 → 松手后整段批量 ASR → KB 单阶段检索 →（可选）LLM 润色 → 剪贴板粘贴」。**  
说话期间没有 partial 文本、没有真正的 VAD、没有流式 ASR API；设计文档里的「两阶段 / 流式阶段 1」和 `AsrCaps.stream` 只是预留，引擎未接通。

---

## 1. 当前端到端流程（Right Option / 可配置热键）

### 1.1 参与模块

| 层 | 路径 | 角色 |
|---|---|---|
| 热键 | `crates/hotkey` | macOS `CGEventTap`（keycode only）；Press / Release |
| 编排入口 | `apps/desktop/src-tauri/src/lib.rs` | `setup_hotkeys` → 独立线程 `smartvoice-dictation`；`begin_locked` / `finish_locked` |
| 引擎 | `crates/core/src/lib.rs` `Engine` | `begin_dictation` / `finish_dictation` / `transcribe_chunk` |
| 采集 | `crates/audio` `AudioCapture` | cpal 采集，**松手时**才 resample → 16 kHz mono i16 |
| ASR | `crates/backend` → `WhisperInProc` / `OpenAiCompatClient` | 批量 `transcribe`；远程为 `POST /v1/audio/transcriptions` |
| KB | `crates/kb` | Press：`select_hotwords`；Release：`retrieve` + `apply_rewrite` |
| 润色 | `crates/llm` + `BackendManager::polish` | `llm_enabled` 时同步 `chat/completions`（非 stream） |
| 注入 | `crates/inject` | 剪贴板 + 模拟 Cmd/Ctrl+V；密码框跳过 |
| UI | overlay `dictation-state`；主窗同事件 | 录音胶囊 / 转写中 / 完成后卡片 |

### 1.2 编号步骤（按住说话）

1. **Press**（默认键名 `RightAlt` = 右 Option）  
   - `HotkeyWatcher` 回调只 `tx.send(HotkeyEvent)`，**不**做 ASR/粘贴。  
   - dictation worker：`begin_locked` → `Engine::begin_dictation`  
     - `AudioCapture::start_on(mic_device_id)`  
     - `current_context()` + `kb.select_hotwords`（Top-K=30，写入 `session_hotwords`）  
     - `phase = Recording`  
   - emit `dictation-state` `{ phase: Recording }` → overlay 显示胶囊（波形 + 计时 +「松开结束」）。

2. **按住期间**  
   - 仅 cpal 把 float PCM 追加到内存缓冲。  
   - **不**调用 ASR、**不**调用 KB `on_stable_fragment`、**不**向 overlay 推文本。  
   - overlay 监听 `audio://level`，但仓库内 **无任何 emit**（波形靠 CSS 动画或 null level）。

3. **Release**  
   - worker：`finish_locked`  
     - 先 emit `Transcribing`  
     - `capture.stop()` → 一次性 `AudioChunk`（16 kHz mono）  
     - `transcribe_chunk(...)`（见下）  
     - emit `Idle` + `last_text`（或 `error`/`notice`）+ `applied_cards`

4. **`transcribe_chunk`（松手后串行）**  
   1. 组装 `AsrRequest`：`language_hint`、`hotwords`、`initial_prompt`（中文偏置句 + 热词后缀）  
   2. `BackendManager::dictate`  
      - 本地 `whisper_inproc`：整段 `WhisperCppBackend::transcribe`  
      - `lan_server` / `cloud_openai`：整段 WAV multipart → `/audio/transcriptions`；失败可 hold 音频 + fallback 策略  
   3. `kb.retrieve(Transcript{text, token_conf: []})` → 归一化 → AC/拼音 → 打分/消解/分级 → `RewritePlan`  
   4. `apply_rewrite` 得到本地替换后文本  
   5. 若 `llm_enabled`：`polish_or_keep` → `validate_polish`  
   6. 密码框则不粘贴；否则 `injector.insert_text`  
   7. 写 `history` + `retrieval_log`（`phase` 固定为 **2**）

5. **托盘 / 首页按钮**  
   - 托盘「开始/结束听写」、首页「开始录音」同样走 `begin_locked` / `finish_locked`（toggle）。

### 1.3 时序图

```mermaid
sequenceDiagram
  actor U as 用户
  participant HK as hotkey tap
  participant W as dictation worker
  participant E as Engine
  participant A as AudioCapture
  participant BM as BackendManager
  participant KB as kb
  participant LLM as llm
  participant I as inject
  participant UI as overlay

  U->>HK: Press RightAlt
  HK->>W: HotkeyEvent::Press
  W->>E: begin_dictation
  E->>KB: select_hotwords
  E->>A: start_on(mic)
  W->>UI: dictation-state Recording

  Note over A: 仅缓冲 PCM，无 ASR

  U->>HK: Release
  HK->>W: HotkeyEvent::Release
  W->>UI: dictation-state Transcribing
  W->>E: finish_dictation
  E->>A: stop → AudioChunk
  E->>BM: dictate(整段)
  BM-->>E: Transcript
  E->>KB: retrieve(全文)
  KB-->>E: rewrite + inject_cards
  opt llm_enabled
    E->>LLM: polish(非流式)
    LLM-->>E: text + validate
  end
  E->>I: insert_text(剪贴板+粘贴)
  W->>UI: Idle + last_text + applied_cards
```

### 1.4 相位与事件

| `DictationPhase` | 何时 | UI |
|---|---|---|
| `Idle` | 默认 / 结束后 | 隐藏或 idle 点（`overlay_show_idle`） |
| `Recording` | Press 成功后 | 胶囊 + 计时 |
| `Transcribing` | Release 后、ASR/KB/润色进行中 | 「转写中」胶囊（**仍无实时字**） |
| `Downloading` | 缺模型下载进度 | 下载胶囊 |

事件：`dictation-state`、`kb-changed`、`backend://status`（常量 `STATUS_EVENT`）、`model-download`、`endpoints-updated`。  
**没有** `partial-transcript` / `stable-fragment` 一类事件。

Tauri commands（听写相关）：`begin_dictation`、`finish_dictation`、`get_phase`、`get_settings` / `save_settings`。

---

## 2. ASR 后端

### 2.1 已实现

| 后端 | 设置值 | 协议 | 流式？ |
|---|---|---|---|
| whisper.cpp（进程内） | `asr_backend=whisper_inproc`（默认） | `whisper-rs` `full()` 整段 | **否**；`AsrCaps.stream=false` |
| LAN OpenAI 兼容 | `lan_server` | `POST …/v1/audio/transcriptions`（WAV multipart） | **否** |
| 云 OpenAI 兼容 | `cloud_openai` | 同上；需 `allow_cloud_audio_upload` | **否** |

占位（未实现）：`SenseVoiceBackend`、`OmniServerBackend`（`crates/asr`）；设计中的 `mlx_sidecar` / Qwen3-ASR（B3）。

### 2.2 关键细节

- **采样**：目标 16 kHz / mono / i16；设备原生速率采集，**仅在 `stop()` 时**线性 resample（`crates/audio/src/lib.rs`）。  
- **Chunk**：会话级一整块，无滑动窗口、无固定 ms 切块。  
- **Whisper**：进程内保留一份 ggml context 和两个 state（终态 / 草稿）。同一路径的第二次转写复用它，不再每次 `WhisperContext::new_with_params`。`asr_warmup=true` 时，启动后、按下听写前、以及本次会话结束后，在后台加载并跑 0.5 秒静音推理，不挡住界面。会话进行中若模型路径变了，先记住，等这次会话结束再加载。`BackendManager::prepare` 仍只看文件在不在，不在这条路上解析 ggml。  
- **Prompt**：`compose_whisper_prompt` / `build_initial_prompt`；中文默认 language=`zh` + 简体偏置；热词进 `initial_prompt`（有 token 预算裁剪）。  
- **Segment**：返回 `TranscriptSegment{stable: true, …}`，但上层只用全文 `text`；`token_conf` 传给 KB 时恒为 `[]`。  
- **Trait 预留（摸底时的代码注释）**：`AsrBackend::feed_stable_hotwords` 默认 no-op；`AsrCaps.stream` 当时写着「Reserved for M5」。文档已不再把流式当 M5。  
- **远程**：无 WebSocket / SSE 转写；健康检查可有 `GET /health` 或 `/models`。

### 2.3 VAD

- `smartvoice_audio::VoiceActivity`：**stub**，`is_speech` 恒返回 `false`，未被管线调用。  
- 架构文档写「M1 含 VAD」，实现未落地。流式窗口切分目前 **没有** VAD 可用。

---

## 3. RAG / 个人 KB / 专名

### 3.1 在管线中的位置（实际）

```
Press  → select_hotwords(ctx)     // 只影响 ASR prompt，不改文本
Release → ASR 全文
       → retrieve(全文)           // 单阶段；日志 phase=2
       → apply_rewrite            // 高置信本地替换
       →（可选）inject_cards → LLM
```

设计目标里的「流式阶段 1：稳定片段 → 精确/拼音召回 → 会话池 → 更新热词、**不改文本**」**未启用**：

- `RetrievalPipeline::on_stable_fragment` 仅把 fragment 推进 `SessionPool`，返回空 `Vec`，**Engine 从不调用**。  
- `docs/KB_DESIGN.md` / `KB_ALGORITHM.md` 明确：M2 延后流式阶段 1；松手后单阶段。

### 3.2 I/O

| API | 输入 | 输出 | 同步？ |
|---|---|---|---|
| `select_hotwords` | `ContextSnapshot` | `HotwordSet{surfaces≤30, prompt_suffix}` | 同步，在 dictation worker |
| `retrieve` | `Transcript` + ctx | `RetrievalOutcome`（hits / rewrite / inject_cards≤5 / prompt_block / log） | 同步，ASR 之后 |
| `apply_rewrite` | 原文 + `RewritePlan` | 替换后字符串 | 同步 |
| 学习 | `update_history_text` 等 | misrecognition 卡片 | 用户事后编辑触发 |

上下文：`smartvoice-context` 默认关闭；`Engine::current_context` 目前主要填 `cloud_llm` / `allow_retrieval`（密码框则关闭检索）。前台 app/窗口标题采集仍是 stub。

分级（设计）：高 ≥0.9 → 本地替换；中 → LLM 注入；低丢弃。冲突分差 &lt;0.1 标 ambiguous。

预算（设计目标，非实测）：KB 路径 &lt;50 ms（不含 ASR/LLM）。

---

## 4. LLM 润色 / 文本优化

| 项 | 现状 |
|---|---|
| 开关 | `llm_enabled`（默认 **false**）；模型页 ASR/LLM 服务开关同步 |
| 时机 | **仅松手后**、KB rewrite 之后、粘贴之前；一次调用 |
| 协议 | OpenAI 兼容 `POST /v1/chat/completions`；**无 `stream: true`** |
| Prompt | `prompts/polish.md` + `prompt_block`（参考词条） |
| 参数 | `polish_timeout_secs` 默认 3；`polish_temperature` 默认 0.2（写入 BackendProfile；部分旧路径仍写死 0.2） |
| 校验 | `validate_polish`：拒描述泄漏 / 臆造专名，失败则回退 rewrite 文本 |
| 失败 | 打日志，保留 rewrite 文本继续粘贴 |
| 流式 | **无**；不宜对每个 partial 全量润色（方案侧应确认） |

Ask / translate 有 prompt 文件，听写主路径不用。

---

## 5. 设置键与功能开关（听写相关）

来源：`crates/storage/src/lib.rs` `AppSettings`（前端 `apps/desktop/src/api.ts` `Settings`）。

| 键 | 默认 | 作用 |
|---|---|---|
| `hotkey` | `RightAlt` | 全局听写键 |
| `hold_to_talk` | `true` | UI 文案「按住/点按」；**热键线程未按此分支**（始终 Press=开始、Release=结束 → 点按模式会立刻结束） |
| `model_id` | `whisper-base` | 本地 ggml 模型 id |
| `mic_device_id` | `null` | 指定麦克风 |
| `language` | `zh` | ASR 语言提示 |
| `asr_backend` | `whisper_inproc` | `whisper_inproc` / `lan_server` / `cloud_openai` |
| `asr_endpoint` / `asr_remote_model` | 空 | 远程 ASR |
| `asr_enabled` | `true` | 模型页 ASR 总开关 |
| `asr_warmup` | `true` | 为真时后台常驻加载 whisper，并跑一段短静音推理 |
| `allow_cloud_audio_upload` | `false` | 云 ASR 上传门闩 |
| `fallback_policy` | `ask` | `ask` / `always` / `never` |
| `fallback_model` | `whisper-base` | 降级本地模型 |
| `pending_max_items` | `20` | 远程失败暂存条数 |
| `llm_enabled` | `false` | 润色总开关 |
| `llm_backend` / `llm_base_url` / `llm_model` | ollama / `127.0.0.1:11434/v1` / `qwen2.5:3b` | 润色后端 |
| `llm_warmup` | `false` | 存设置；prepare 仅探测 Ollama |
| `polish_timeout_secs` / `polish_temperature` | 3 / 0.2 | 润色超时与温度 |
| `overlay_*` | enabled 开 | HUD 显示/idle 点/锁定/位置 |
| `endpoints` | `[]` | 多端点配置（PR #10） |

前端仍有 `encrypt_local_data` / `asr_confidence_weighting`（PR #4 遗留 UI），**主分支 `AppSettings` 无对应字段**（与本摸底弱相关）。

M1-2 起设置里有边说边出字开关，旧 `settings.json` 缺这些键时按默认值读入：`streaming_asr`、`show_partial_in_overlay`、`stream_revision_enabled` 默认开；`stream_lookback_ms=8000`、`stream_revision_confirm=2`、`stream_hop_ms=400`、`stream_window_ms=1200`、`stream_min_speech_ms=280`、`vad_margin_db=9`、`stream_draft_model=whisper-base`、`kb_stream_phase_a=auto`、`kb_stream_rewrite_high_only=false`、`polish_mode=end_only`。每一项都能单独关掉。会话开始时按已选后端协商：本机 sidecar 就绪走 Native，否则已选的本地 whisper 且模型文件在则 Rolling，否则批量。批量且用户打开了边说边出字时提示「当前后端不支持边说边出字，松开后识别」。说话过程中改模型或后端，下一轮才生效。用户自填的 `api_url` 连不上仍警告，且不会静默改成本地 whisper。

---

## 6. 关键源文件与文档

### 6.1 代码

| 文件 | 为何重要 |
|---|---|
| `apps/desktop/src-tauri/src/lib.rs` | 热键→worker→begin/finish、事件 emit、托盘 |
| `crates/core/src/lib.rs` | `begin_dictation` / `finish_dictation` / `transcribe_chunk` / `polish_or_keep` |
| `crates/hotkey/src/lib.rs` | Press/Release；默认 RightAlt；hold_to_talk 字段 |
| `crates/audio/src/lib.rs` | 采集、stop 时 resample、VAD stub |
| `crates/asr/src/{lib,whisper}.rs` | AsrRequest/Transcript、whisper 整段、`feed_stable_hotwords` |
| `crates/backend/src/{manager,whisper,openai_http,traits}.rs` | `dictate`、caps.stream、远程 transcriptions、polish |
| `crates/kb/src/{retrieval,matcher,text}.rs` | 热词、单阶段 retrieve、`on_stable_fragment` 空壳、n-gram 窗 |
| `crates/llm/src/lib.rs` + `prompts/polish.md` | 润色与校验 |
| `crates/inject/src/lib.rs` | 粘贴 / 密码框 |
| `crates/storage/src/lib.rs` | `AppSettings` |
| `apps/desktop/src/windows/recording-overlay/Overlay.tsx` | HUD；只反映 phase，无 partial 文本 |
| `apps/desktop/src/api.ts` | Phase / Settings / `listenState` |

### 6.2 文档

| 文档 | 内容 |
|---|---|
| `docs/architecture.md` | 总览；KB 两阶段目标 vs M1 现状 |
| `docs/KB_ALGORITHM.md` | 流程图/时序/步骤 IO/API（设计目标延迟） |
| `docs/KB_DESIGN.md` | 明确 M2 **不做**流式阶段 1 |
| `docs/BACKEND_DESIGN.md` | BackendManager、`AsrCaps.stream` 预留、降级策略 |
| `docs/design/REPORT.md` | 摸底时把流式写在 M5。该说法已从 `docs/architecture.md` 和 `docs/BACKEND_DESIGN.md` 去掉，以技术方案为准 |
| `docs/design/LOCAL_PLAN.md` | 本地模型档位；可加 VAD/按块流式 |
| `docs/design/KB_DESIGN.md` | 设计原文副本 |

---

## 7. 流式改造的延迟敏感瓶颈

1. **整段门闩**：首字延迟 ≈ 整段说话时长 + ASR(+KB+LLM)。说话越长越「顿」。  
2. **Whisper context**：M1-3 起同一路径复用常驻 context，`asr_warmup` 在后台做一次短静音推理。会话中换模型要等松手。采集仍只在 stop 时 resample，流式切片还没做。  
3. **采集只在 stop 时 resample**：流式若要边录边推，需改成运行中环形缓冲 + 周期切片（或边采边转 16 kHz）。  
4. **无 VAD**：无法可靠切「语音起点 / 静音边界」；硬时间窗会切到词中间。  
5. **KB/润色假设单次全文**：`retrieve` + `validate_polish` + 一次粘贴；若对每个 partial 全跑，CPU/LLM 会爆，且专名替换会闪烁。  
6. **Overlay 无 partial 通道**：只有 phase；需新事件（如 `dictation-partial`）和「未稳定 / 已稳定」样式。  
7. **注入只适合定稿**：中间结果若 Cmd+V 进输入框，撤销成本高；方案应坚持「浮窗即时、松手后粘贴」。  
8. **远程 ASR 仅 multipart 整文件**：LAN/云要流式需另协议（WS/SSE/chunked）；`stream` 能力位可用来降级批量。  
9. **dictation worker 单线程串行**：Press/Release 队列处理；流式循环需避免阻塞 Release 定稿。  
10. **Engine `Mutex`**：UI 命令与听写共享一把锁；流式后台任务要小心锁粒度。

---

## 8. 当时的开放问题（2026-10-21 已关闭）

1. **默认引擎**：主路径用 sglang-omni 原生流式；whisper 滚动伪流式作备选。用 `StreamCap` 区分，不再用一个布尔值。  
2. **窗口参数**：备选路径 hop 400 ms、窗 1200 ms、回看 8000 ms；有语音才解码。  
3. **稳定准则**：回看窗口内连续 2 次一致才修订；长停顿或超出回看则锁定。  
4. **KB 阶段 1**：第二批再做。说话中只收集候选，不改浮窗正文。  
5. **润色**：默认只在松手后。停顿预览是更后面的可选项，默认关。  
6. **设置**：总开关 `streaming_asr`，每一项都能单独关。  
7. **`hold_to_talk=false`**：M1-1 修。点按是按下开始、再按结束。  
8. **partial 是否进历史**：不进。历史只存终态。  
9. **远程流式**：本里程碑不做。LAN/云保持批量，直到服务端有原生流式。不做 HTTP 短窗。  
10. **与 fallback 交互**：用户自填 api_url 不可达时警告，降级本地必须确认，不静默切换。

---

## 9. 对照：设计目标 vs 代码

| 设计（architecture / KB / BACKEND） | 代码现状 |
|---|---|
| 流式阶段 1 边说边召回热词 | 未调用；`on_stable_fragment` 空壳 |
| 边说边出字 | 摸底时未做；`AsrCaps.stream=false`。之后不再标成 M5 非目标，见技术方案 §19 |
| VAD | stub，未接线 |
| 热词 → ASR initial_prompt | ✅ Press 时 select_hotwords |
| 松手后 retrieve + rewrite + 可选 LLM + 粘贴 | ✅ |
| 常驻模型 / warmup | M1-3：whisper context 常驻；`asr_warmup` 后台加载并跑 0.5 秒静音 |
| `audio://level` 波形 | overlay 监听；后端未 emit |

---

*摸底完成。方案已确认，见 [STREAMING_TECH_DESIGN.md](STREAMING_TECH_DESIGN.md)。*
