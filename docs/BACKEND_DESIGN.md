# SmartVoice：模型后端服务 · 首次引导 · 后端状态设计

> 关联文档：[REPORT.md](REPORT.md)、[KB_DESIGN.md](KB_DESIGN.md)、[COMPETITOR_ANALYSIS.md](COMPETITOR_ANALYSIS.md)。
> 对应仓库：`Eveosev/SmartVoice`（Tauri 2 + Rust）。现状：M1 完成（右 Option → whisper.cpp 进程内 → CGEvent 粘贴），M2 v1 完成（词典/KB），PR #4（实验开关）待测。
> **本文所有延迟、内存、体积数字均为「估计值」或「竞品公开值」，已逐一标注；不是 SmartVoice 实测。**
> **v2 修订（2026-10-16 用户决策）**：①用户自填 api_url 的后端不可达时明确报错+给操作，**降级本地必须经用户确认**（可记住选择），新增状态「等待用户确认降级」；②恢复的录音不自动粘贴；③Mac 本地服务直接采用 sglang-omni 的原生 MLX 运行时（Apache-2.0）；④开发默认 Qwen3-ASR-0.6B，0.6B vs 1.7B 评测排入后续；⑤空闲卸载默认关；⑥本机/局域网/云 v1 全部支持，同一 OpenAI 兼容客户端，保留云端上传同意开关；⑦局域网允许 HTTP，但必须带 token；⑧模型清单在线更新默认关。
> 原则：**先展示再确认**；**每个功能都能在设置里开关**；客户端（UI 与听写流水线）**只依赖统一的「后端状态」**，不关心后端是进程内、本机 sidecar、局域网还是云端。

---

## 0. 大纲

| § | 内容 |
|---|---|
| 1 | 目标与非目标 |
| 2 | 总体架构（流程图） |
| 3 | 后端类型与 trait 抽象 |
| 4 | 统一状态模型与状态机（重试/退避） |
| 5 | 首次使用引导（3 步） |
| 6 | 日常体验：状态点、热键时刻、预热、空闲卸载 |
| 7 | 设置项与默认值 |
| 8 | 时序图（首启 / 正常听写 / 加载中按热键 / 服务器断线降级 / 切换模型） |
| 9 | 模块 I/O 表 |
| 10 | API：Tauri 命令、事件、sidecar HTTP、Rust 结构体、模型清单 JSON |
| 11 | 错误码与用户文案 |
| 12 | 隐私说明 |
| 13 | 测试计划与验收标准 |
| 14 | 实施里程碑（crate / PR 映射） |
| 15 | 待用户确认的决策 |

---

## 1. 目标与非目标

**目标**
1. 模型服务独立成「后端」，ASR 与 LLM（润色）可分别选择、分别替换，互不影响。
2. 客户端只看一个统一 `BackendStatus`；所有提醒（引导、状态点、浮窗、通知）都由状态驱动。
3. 首次使用 3 步完成：选后端 → 选模型 → 试一句，可以看到真实耗时。
4. **任何时候按热键都不丢话**：后端没准备好时先录音缓存，就绪后自动识别或降级识别。
5. 复用已有离线模型（M1 的模型路径解析顺序），不重复下载。

**非目标（本期不做）**
- 我们自己托管云服务；云端只接用户自填的 OpenAI 兼容接口。
- 在 SmartVoice 内部署/运维 3090 服务器（只提供部署说明和连接测试）。
- Windows/Linux 的 MLX（MLX 仅 Apple Silicon）。

流式边说边出字不再标成 M5 或非目标。规格在 [streaming/STREAMING_TECH_DESIGN.md](streaming/STREAMING_TECH_DESIGN.md)：主路径是本文 §3.1 的 sglang-omni 原生 MLX 运行上的 Qwen3-ASR 实时接口；whisper 滚动伪流式是备选。局域网和云在服务端提供原生流式之前保持批量，**不做** HTTP 短窗上传。`stream` 能力位改成 `None` / `Rolling` / `Native`，不再是「留给 M5 的布尔值」。用户自填 `api_url` 不可达时的警告和确认降级仍按本文 §4.4，不因流式而静默切换。

---

## 2. 总体架构

```mermaid
flowchart LR
  subgraph UI[前端 WebView]
    OB[首次引导向导]
    TRAY[菜单栏状态点]
    HUD[录音浮窗]
    SET[设置-模型后端]
  end
  subgraph CORE[Rust 核心 src-tauri]
    HK[hotkey: CGEventTap] --> DW[dictation worker]
    DW --> AB[AudioBuffer / 待识别队列]
    DW --> BM
    BM[BackendManager]
    BM --> REG[BackendRegistry]
    BM --> HC[HealthCache 状态缓存]
    BM --> SUP[SidecarSupervisor]
    BM --> MS[ModelStore 下载/校验/路径解析]
    DW --> KB[KB 召回/改写 M2]
    DW --> PASTE[CGEvent Cmd+V]
  end
  subgraph BACKENDS[后端实现]
    W[WhisperInProc<br/>whisper-rs 进程内]
    MLX[MlxSidecar<br/>Qwen3-ASR server 127.0.0.1]
    LAN[LanServer<br/>SGLang/vLLM 双 3090]
    CLD[Cloud OpenAI 兼容]
    OLL[LLM: Ollama/LAN/Cloud]
  end
  REG --> W & MLX & LAN & CLD & OLL
  SUP -. 拉起/守护 .-> MLX
  BM -- "Tauri event backend://status" --> TRAY & HUD & OB & SET
  OB & SET -- "invoke backend_*" --> BM
```

要点：
- `BackendManager` 是唯一入口。听写 worker 只调 `bm.transcribe(req)` / `bm.polish(req)`，状态由 BM 统一管理。
- 所有 HTTP 后端（本机 sidecar、LAN、云）**用同一个 OpenAI 兼容客户端**，加一个可选的 `GET /health`。进程内 whisper 用适配器实现同一个 trait。
- `HealthCache`：状态有 TTL 缓存（默认 5s），热键时刻读缓存不阻塞；缓存过期时异步刷新。

---

## 3. 后端类型与 trait

| kind | 角色 | 平台 | 传输 | 健康检查 | 备注 |
|---|---|---|---|---|---|
| `whisper_inproc` | ASR | 全平台 | 进程内 FFI | 本地模型已加载即就绪 | 现有 M1 实现；**永远是保底后端** |
| `mlx_sidecar` | ASR（可选 LLM） | macOS Apple Silicon | HTTP loopback `127.0.0.1:<随机端口>` | `GET /health` | **sglang-omni 原生 MLX 运行时**，Qwen3-ASR-0.6B（默认）/1.7B；由应用拉起子进程 |
| `lan_server` | ASR + LLM | 任意 | HTTP(S) 局域网，**HTTP 时必须带 Bearer token** | `GET /health` 或回落 `GET /v1/models` | SGLang/vLLM 部署在双 3090；用户自填 api_url |
| `cloud_openai` | ASR + LLM | 任意 | HTTPS | `GET /v1/models`（无 /health 时） | 用户自填 api_url 与 Key；需打开上传同意开关 |
| `ollama`（已有） | LLM | 任意 | HTTP | `GET /v1/models` | PR #4 中的润色默认 `127.0.0.1:11434/v1` |

> **一个协议、一个客户端**：sidecar、LAN、云在 v1 全部支持，都走同一个 `OpenAiCompatClient`（`/v1/audio/transcriptions`、`/v1/chat/completions`、`/v1/models`、可选 `/health`），差别只在 `BackendProfile{origin: local|user_url, base_url, auth, consent}`。凡 `origin=user_url`（LAN/云）都属于「用户自填 api_url 后端」，适用 §4.4 的确认降级规则。
>
> 第三方服务（vLLM、SGLang、云）一般**没有**我们的 `/health`：客户端回落到 `GET /v1/models`。能连通、且列表里有目标模型，就记为 `ready`，此时没有 progress/eta。

### 3.1 Mac 本地服务选型：sglang-omni 原生 MLX 运行时

- 决定：直接采用 sglang-omni 的原生 MLX 运行时作为 `mlx_sidecar`，不自研推理。
- 许可（已核对本地克隆 `/workspace/competitors/sglang-omni`，commit `7ed19ef`，2026-10-16 13:29 UTC+8）：根目录 `LICENSE` 与 `Voxt/LICENSE` 均为 **Apache License 2.0**。可商用、可修改、可再分发；我们分发时要附带 LICENSE/NOTICE，并在改动的文件里注明修改。
- 依据：`pyproject.toml` 在 `darwin/arm64` 下依赖 `mlx>=0.32.0`（注释写着 "floor enforced by SGLang's MLX runtime gate"）和 `mlx-lm`，并由 `SGLANG_USE_MLX=1` 开关启用（`install.sh` 会检查 MLX Metal 是否可用）；Voxt 侧的 `Voxt/Voxt/Transcription/MLXNativeLiveRuntime.swift` 是它的客户端运行时。
- 集成方式：把它打包成 Tauri `externalBin`，由 Supervisor 拉起，监听 loopback 和随机端口；若上游的 HTTP 端点和 §10.3 的约定不一致，就加一层薄适配（只补 `/health` 和 token 校验），不改推理代码，方便跟上游同步。
- 备注：`mlx-audio`（Voxt 的 Swift 运行时 `import MLXAudioSTT` 也用到）只作为排障时的对照实现，**不作为主路线**。
- 待核实：打包后体积、冷启动时间、是否需要附带 Python 运行时。B4 开始前在 Mac 上实测，结果记入清单的 `speed_hint`。

```rust
#[async_trait]
pub trait AsrBackend: Send + Sync {
    fn id(&self) -> &BackendId;
    fn kind(&self) -> BackendKind;
    fn capabilities(&self) -> AsrCaps;            // hotwords, prompt, languages, stream: None|Rolling|Native
    async fn health(&self) -> BackendHealth;       // 映射为统一状态
    async fn prepare(&self, opts: PrepareOpts) -> Result<(), BackendError>; // 加载/预热
    async fn transcribe(&self, req: AsrRequest) -> Result<AsrResult, BackendError>;
    async fn unload(&self) -> Result<(), BackendError>;
}

#[async_trait]
pub trait LlmBackend: Send + Sync {
    fn id(&self) -> &BackendId;
    async fn health(&self) -> BackendHealth;
    async fn prepare(&self, opts: PrepareOpts) -> Result<(), BackendError>;
    async fn chat(&self, req: ChatRequest) -> Result<ChatResult, BackendError>;
    async fn unload(&self) -> Result<(), BackendError>;
}
```

---

## 4. 统一状态模型与状态机

### 4.1 状态

| 状态 | 枚举 | 状态点 | 含义 |
|---|---|---|---|
| 未配置 | `unconfigured` | 灰 | 没选后端或缺模型 |
| 下载中 | `downloading` | 黄（带进度环） | 正在下载/校验模型 |
| 加载中 | `loading` | 黄（呼吸） | sidecar 启动、模型加载或预热中 |
| 就绪 | `ready` | 绿 | 可以识别 |
| 不可用 | `unavailable` | 红 | 连不上、崩溃、校验失败，正在自动重试 |
| 等待用户确认降级 | `awaiting_fallback_confirm` | 红（带「?」角标） | 用户自填 api_url 的后端不可达，已弹出提示，等用户选择；**录音继续缓存** |
| 降级本地 | `degraded_local` | 橙 | 用户已确认（或已记住「总是降级」），正在用本地 whisper 顶上 |
| 空闲已卸载 | `idle_unloaded` | 绿色空心 | 空闲时卸载了模型，按热键会自动加载（就是 `ready` 的子态） |

ASR 与 LLM **各有一个状态**；菜单栏点显示 ASR 状态（决定能不能听写），LLM 异常只在设置页和浮窗角标里提示，因为润色失败会自动跳过（PR #4 已有 3s 超时回退）。

### 4.2 状态机

```mermaid
stateDiagram-v2
  [*] --> 未配置
  未配置 --> 下载中: 引导/设置中选择需下载的模型
  未配置 --> 加载中: 选择已存在模型 / 远程后端
  下载中 --> 加载中: SHA256 校验通过
  下载中 --> 不可用: 校验失败或网络错误(可续传重试)
  加载中 --> 就绪: health=ready 且预热完成
  加载中 --> 不可用: 超时(默认 90s, 估计值)或进程退出
  就绪 --> 空闲已卸载: 空闲 N 分钟(开关)
  空闲已卸载 --> 加载中: 热键按下 / 预热触发
  就绪 --> 不可用: 健康检查连续 2 次失败 / 请求失败
  不可用 --> 加载中: 退避重试
  不可用 --> 等待用户确认降级: 用户自填 api_url 后端 且 本地 whisper 可用 且 fallback_policy=ask
  不可用 --> 降级本地: fallback_policy=always(用户曾勾选记住)
  等待用户确认降级 --> 降级本地: 用户点「用本地识别」
  等待用户确认降级 --> 不可用: 用户点「稍后重试」/ 关闭提示(录音入待识别队列)
  等待用户确认降级 --> 就绪: 确认期间主后端恢复(提示自动收起)
  降级本地 --> 就绪: 主后端恢复(后台探测成功)
  就绪 --> 加载中: 用户切换模型
  不可用 --> 未配置: 用户清除配置
```

### 4.3 重试与退避

- 指数退避：1s → 2s → 4s → 8s → 16s → 30s（封顶），加 ±20% 抖动；每次进入 `ready` 后清零。
- sidecar 崩溃：Supervisor 立刻重启 1 次；**5 分钟内崩溃 3 次**就停止自动重启，状态保持 `unavailable`，错误码为 `E_SIDECAR_CRASH_LOOP`，等用户点「重试」。
- 远程后端：保持退避探测；用户按热键时额外**立即探测一次**（≤800ms 超时，估计值），不受退避节奏限制。
- 判定「不可用」需连续 2 次失败，避免网络抖动造成状态点闪烁。

### 4.4 降级必须经用户确认（v2 替换原「乐观本地降级」）

- 适用：所有 `origin=user_url` 的后端（LAN、云）。本机 sidecar 崩溃同样走确认流程（它也不是用户默认选的 whisper）。
- **不静默、不自动**：主后端不可达时，先进入 `unavailable`，给出明确的错误（错误码 + 地址 + 原因）和操作按钮；只有本地 whisper 可用时才额外提供「用本地识别」选项。
- 提示形态：录音时或松手后，浮窗展开成确认卡片；不在录音时，用菜单栏下拉加系统通知。卡片按钮如下：
  - 「用本地识别」：本次降级；
  - 「稍后重试」：录音进入待识别队列；
  - 「检查设置」：打开 设置 → 模型后端；
  - 勾选框「记住我的选择」：写入 `fallback_policy = always | never`，以后不再询问。设置里可以改回 `ask`。
- 等待确认期间：音频一直保存在 AudioBuffer，**不丢话**；用户可以继续按热键录新的一段，按顺序排队（上限 `pending_max_items`，默认 20）。
- 确认后：当前缓存的录音用本地 whisper 识别。因为用户可能已经切走，是否自动粘贴按 §6.2 的前台 App 校验处理；结果标注「本地识别」，原音频保留，可以「用主模型重新识别」。
- 主后端恢复：如果确认卡片还开着，就自动收起，排队的录音改由主后端识别（同样不盲粘贴）。处于 `degraded_local` 时，恢复后自动切回主后端，菜单里提示「已重新连接」。
- 删除原来的 `fallback_wait_ms`（不再有静默等待后自动降级）。

---

## 5. 首次使用引导（3 步）

```mermaid
flowchart TD
  S([首次启动 / 设置中「重新引导」]) --> D[硬件检测: 芯片/内存/磁盘/GPU]
  D --> R{推荐}
  R -->|Apple Silicon 且内存≥16GB| R1[推荐 本机 MLX Qwen3-ASR-0.6B]
  R -->|Intel Mac / 内存<16GB| R2[推荐 本机 whisper.cpp small/base]
  R -->|检测到已保存的 LAN 地址| R3[推荐 局域网服务器]
  R1 & R2 & R3 --> S1[第1步 选后端: 本机 / 局域网 / 云端]
  S1 -->|局域网/云| T[测试连接: /health 或 /v1/models + 发 1s 静音转写]
  T -->|失败| T2[显示错误码+修复建议] --> S1
  T -->|成功| S2
  S1 -->|本机| S2[第2步 选模型: 表格展示]
  S2 --> P{模型路径解析找到文件?}
  P -->|是| V[SHA256 校验] -->|通过| L
  P -->|否| C{下载 或 导入目录}
  C -->|下载| DL[断点续传 + 进度/ETA] --> V
  C -->|导入| IM[选择目录 -> 按清单匹配文件] --> V
  V -->|失败| C
  L[加载+预热] --> S3[第3步 试一句: 按右 Option 说话]
  S3 --> RES[显示识别结果 + 分段耗时]
  RES -->|满意| DONE([完成, 写 onboarding_done=true])
  RES -->|不满意| S2
  S3 -.可跳过.-> DONE
```

### 5.1 第 1 步：选后端
- 三张卡片：**本机**（隐私最好，离线可用）、**局域网服务器**（质量和速度最好，需要你的 3090 开着）、**云端接口**（零部署，音频会上传）。
- 硬件检测（`backend_detect_hardware`）：`sysctl hw.optional.arm64`、`hw.memsize`、可用磁盘空间；检测结果会展示给用户（「先展示」），推荐卡片带「推荐」角标。
- 局域网/云：填 `endpoint`、`api_key`（可空）、`asr_model`、`llm_model`（可空），点「测试连接」。测试分 3 项打勾：连通 → 模型存在 → 1 秒静音转写成功（顺便测往返延迟）。
- 「润色 LLM」在这一步**默认折叠、可跳过**，之后去设置里开（跟 PR #4 的 `polish_enabled` 默认 OFF 一致）。

### 5.2 第 2 步：选模型

| 模型 | 后端 | 磁盘（约） | 常驻内存（约） | 速度 | 中文/专名 | 说明 |
|---|---|---|---|---|---|---|
| whisper base | whisper.cpp | ~142MB | ~0.3GB（估） | 快（本机实测 10s 音频 1.3–2.5s，Linux CPU） | 弱，会混出繁体 | M1 现状、保底 |
| whisper small | whisper.cpp | ~466MB | ~0.8GB（估） | 中（估） | 中 | Intel Mac 推荐 |
| Qwen3-ASR-0.6B | MLX sidecar | ~1.2–1.9GB（估，看量化） | ~2GB（估） | 待 Mac 实测 | 较好（竞品评测里实体不加热词 5/8） | Apple Silicon 默认推荐 |
| Qwen3-ASR-1.7B-8bit | MLX sidecar | ~2GB（估） | ~2.5GB（估） | VoxWeft 公开值：M2 上 10s 音频约 1.2s（未验证） | 好（估） | 内存 ≥16GB 推荐 |
| Qwen3-ASR-1.7B | LAN（SGLang/vLLM） | 服务器侧 | 服务器侧 | 待 3090 实测 | 好 | 局域网推荐 |

> 体积和内存在实现时以**模型清单 JSON** 里的 `size_bytes`、`mem_estimate_mb` 为准，UI 直接读清单，不在代码里写死。

- **路径解析顺序**（沿用 M1）：`SMARTVOICE_MODELS_DIR` → 设置 `models_dir` → `~/Library/Caches/smartvoice/models` → `~/.cache/smartvoice/models`。任意一处找到且校验通过就直接用，**不下载**。
- **目录布局**：每个模型一个文件夹，文件夹名就是模型 id。文件模型是 `{根}/{id}/{文件名}`，例如 `whisper-base/ggml-base.bin`。目录模型（清单 `layout = "directory"`）的路径就是这个文件夹，也是传给引擎的模型路径。每个文件夹可以带一份小的 `model.json`（来源、版本、文件列表）。别名目录不改名时，映射写在模型根目录的 `.smartvoice-layout.json`。
- **启动迁移**：根目录上已知的扁平文件 `ggml-*.bin` 会原子挪进对应文件夹。目标已存在则两边都留，只记日志。跨卷会先复制再替换；复制或改名失败时删掉半成品，**不删原来的文件**。用户自己 clone 的 Hugging Face 目录（例如 `Qwen3-ASR-0.6B-hf`，有 `config.json` 和非空 `*.safetensors`，或名字在别名里）会认成已下载，不改名、不删 `.git`、不重新下载。计算体积时忽略 `.git` 和 `*.part`。模型页可以在用户确认后把别名目录改成规范名，改名不会删 `.git`。
- **未完成下载**：旧缓存和新目录里的 `.part` 不会自动删。模型页提示「发现未完成下载」，清理要用户点按钮。
- **Qwen3-ASR-0.6B**：`Qwen/Qwen3-ASR-0.6B-hf` 的 safetensors 目录可以直接作为 sglang-omni 的 `--model` 路径，不需要转换，也不换成 mlx 版本。元数据 `sglang_omni_model_path` 为 true，附注「该目录可直接作为 sglang-omni 的 --model 路径（来源：用户实测确认）」。
- **下载**：HTTP Range 断点续传，先写到 `*.part`，完成后做 SHA256 校验，通过才原子 rename；支持多镜像（HF 主站 / `hf-mirror` / 用户自定义），可以暂停、取消；进度事件 ≤4 次/秒。
- **导入目录**：用户选目录 → 按清单里的 `files[]` 匹配文件名 → 校验 SHA256 → 默认记录为 `models_dir`（不复制，可选「复制到缓存目录」）。
- 校验失败的文案会写出哪个文件不一致，给「重新下载此文件」按钮。

### 5.3 第 3 步：试一句
- 提示语：「按住右 Option，说一句话，比如：『明天下午三点和通富微电开会』」（示例里放一个用户词典里的词，同时验证 KB）。
- 结果卡片：识别文本，加分段耗时 `录音时长 / 上传 / ASR / KB / 润色 / 总计`（毫秒，**实测值**，来自 `AsrResult.timings`）。
- 按钮：「好，完成」「换个模型」「再试一次」。另有「跳过」，跳过后状态点仍按真实状态显示。

---

## 6. 日常体验

### 6.1 菜单栏状态点

| 状态 | 点 | 菜单首行文案 | 菜单操作 |
|---|---|---|---|
| unconfigured | ⚪ 灰 | 尚未设置识别模型 | 开始设置 |
| downloading | 🟡 进度环 | 正在下载 Qwen3-ASR-0.6B · 42% · 约 3 分钟 | 暂停 / 取消 |
| loading | 🟡 呼吸 | 正在加载模型 · 约 8 秒 | — |
| ready | 🟢 | 就绪 · Qwen3-ASR-0.6B（本机） | 切换模型 / 卸载 |
| idle_unloaded | 🟢 空心 | 已空闲释放内存，按热键自动加载 | 立即加载 |
| unavailable | 🔴 | 无法连接 3090 服务器 · 12 秒后重试 | 重试 / 切换后端 / 查看详情 |
| degraded_local | 🟠 | 主后端不可用，正在用本地 whisper | 重试主后端 / 关闭降级 |

ETA 只在后端上报 `eta_ms` 时显示，并标「约」；本机加载的 ETA 用**上次加载耗时的滑动平均**估算（第一次加载不显示 ETA）。

### 6.2 热键按下时的行为

```mermaid
flowchart TD
  K[右 Option 按下] --> REC[立即开始录音 → AudioBuffer]
  K --> Q{读 HealthCache}
  Q -->|ready| N[正常: 松手即识别]
  Q -->|idle_unloaded| PW[触发 prepare] --> N
  Q -->|loading/downloading| HUD1[浮窗: 模型加载中，说完会自动识别]
  Q -->|unavailable| PROBE[立即探测一次 ≤800ms]
  PROBE -->|恢复| N
  PROBE -->|仍失败| F{fallback_policy}
  F -->|always| FB[松手后用本地 whisper, 浮窗标「本地识别」]
  F -->|ask 且本地可用| ASK[浮窗确认卡片: 用本地识别 / 稍后重试 / 检查设置<br/>录音继续缓存]
  ASK -->|用本地识别| FB
  ASK -->|稍后重试/关闭| SAVE
  F -->|never 或本地不可用| SAVE[保存音频到待识别队列<br/>浮窗: 错误 + 已保存，恢复后可重新识别]
  Q -->|unconfigured| FB2{本地 whisper 模型存在?}
  FB2 -->|是| N
  FB2 -->|否| OPEN[浮窗: 还没设置识别模型 + 打开引导]
  HUD1 --> W{松手后等待 ≤ load_wait_max_s}
  W -->|就绪| N2[识别缓存音频 → 粘贴]
  W -->|超时| F
  Q -->|awaiting_fallback_confirm| ASK
```

- **不丢话**：录音不依赖后端状态，音频（16kHz mono PCM，内存里）一直保留到粘贴成功；失败的进入「待识别队列」，落盘位置见 §12。
- **加载完成后的粘贴目标**：如果等待期间用户切换了 App，会弹「识别完成，已复制到剪贴板」通知，而不是盲粘贴（避免贴错窗口）。判断依据：按下热键时记录前台 App 的 bundle id，粘贴前比对。
- 待识别队列（**已确认：不自动粘贴**）：后端恢复后在菜单里显示「有 2 段录音待识别」；**默认不自动粘贴**，只能手动从历史里复制（避免延迟很久后突然往当前窗口里插字）。

### 6.3 预热
- **启动时预热**（`prewarm_on_launch`，默认开）：应用启动后延迟 3s 在后台 `prepare()`，sidecar 用 1s 静音跑一次推理来触发 kernel 编译和缓存。
- **热键按下预热**（`prewarm_on_hotkey`，默认开）：按下就 `prepare()`（幂等），录音的这几秒正好用来加载。
- 远程后端的「预热」就是一次 `/health` 探测，加上保持 HTTP keep-alive 连接。

### 6.4 空闲卸载
- `idle_unload_minutes`，默认 **0 = 不卸载（已确认默认关）**；可选 5/15/30/60。
- 只对本机后端生效（sidecar 进程退出，或 whisper 释放上下文）；卸载后状态是 `idle_unloaded`。
- 内存压力：macOS 发出 `DISPATCH_MEMORYPRESSURE_CRITICAL` 时，如果开了 `unload_on_memory_pressure`（默认开），就提前卸载并通知用户。

### 6.5 通知文案（草稿）

| 场景 | 形式 | 文案 |
|---|---|---|
| 首次加载完成 | 系统通知（仅首次） | SmartVoice 已就绪。按住右 Option 开始说话。 |
| 加载中按热键 | 浮窗 | 模型加载中，说完会自动识别… |
| 加载超时 | 浮窗 | 模型还没加载好（已等 {n} 秒）。录音已保存。 [用本地识别] [继续等待] |
| 用户自填地址不可达 | 浮窗确认卡片 / 通知 | 连接不上「{name}」（{api_url}）：{reason}。录音已保存，不会丢。 [用本地识别] [稍后重试] [检查设置] ☐ 记住我的选择 |
| 本地 whisper 也不可用 | 浮窗 | 连接不上「{name}」，本地也没有可用模型。录音已保存。 [检查设置] [下载本地模型] |
| 已确认降级 | 浮窗角标 | 本地识别（{name} 不可用）· 可在历史中用主模型重新识别 |
| 鉴权失败 | 对话框 | 「{name}」拒绝了访问（401/403）：token 或 API Key 无效。 [修改] |
| 服务器恢复 | 菜单（不弹通知） | 已重新连接 3090 服务器 |
| 不降级、音频已保存 | 浮窗 | 识别服务不可用，录音已保存，可在历史中重新识别 |
| 下载完成 | 系统通知 | Qwen3-ASR-0.6B 下载完成，正在加载 |
| 校验失败 | 对话框 | 模型文件校验失败（{file}）。可能下载不完整，要重新下载这个文件吗？ |
| 磁盘不足 | 对话框 | 磁盘空间不足：需要约 {need}，当前可用 {free}。 |
| 崩溃循环 | 菜单 + 通知 | 本地模型服务多次意外退出，已停止自动重启。点击查看日志或换一个模型。 |
| 切到其他 App | 系统通知 | 识别完成，已复制到剪贴板（未自动粘贴，因为你切换了窗口） |
| 内存压力卸载 | 系统通知 | 系统内存紧张，已暂时释放识别模型。下次按热键会自动加载。 |

通知频率限制：同一错误码 10 分钟内只弹一次系统通知（`notify_dedupe_minutes`）。

---

## 7. 设置项（设置 → 模型后端）

| key | 类型 | 默认 | 说明 |
|---|---|---|---|
| `asr_backend` | enum | 由引导决定；未引导时为 `whisper_inproc` | `whisper_inproc / mlx_sidecar / lan_server / cloud_openai` |
| `asr_model` | string | 引导决定；Apple Silicon 开发默认 `qwen3-asr-0.6b` | 清单里的 model id，或远程模型名 |
| `asr_endpoint` | url | 空 | LAN/云用；例 `http://192.168.1.50:30000/v1` |
| `asr_api_key` | secret | 空 | LAN 走 HTTP 时**必填 token**；**存钥匙串** `SmartVoice / asr-api-key`，设置文件里只存 `has_key` |
| `llm_backend` | enum | `ollama` | 与 PR #4 的 polish 设置合并 |
| `llm_endpoint` / `llm_model` | | `http://127.0.0.1:11434/v1` / `qwen2.5:3b` | 沿用 PR #4 |
| `llm_api_key` | secret | 空 | 钥匙串 `SmartVoice / llm-api-key` |
| `models_dir` | path | 空 | 参与路径解析第 2 位 |
| `fallback_policy` | enum | **`ask`** | `ask`（弹确认）/ `always`（总是降级）/ `never`（不降级，只入队）；由「记住我的选择」写入 |
| `fallback_model` | string | `ggml-base` | 保底模型，可换 small |
| `pending_max_items` | int | 20 | 等待确认 / 待识别队列上限 |
| `load_wait_max_s` | int | 20 | 加载中按热键后最多等多久再降级 |
| `prewarm_on_launch` | bool | 开 | |
| `prewarm_on_hotkey` | bool | 开 | |
| `idle_unload_minutes` | int | 0（不卸载） | 5/15/30/60 |
| `unload_on_memory_pressure` | bool | 开 | |
| `health_poll_secs` | int | 15（ready）/ 2（loading） | 自适应轮询 |
| `manifest_auto_update` | bool | **关** | 只在用户点「检查更新」时拉清单 |
| `download_mirror` | enum | `auto` | `huggingface / hf_mirror / custom` |
| `keep_failed_audio` | bool | 开 | 失败音频进待识别队列 |
| `failed_audio_retention_days` | int | 7 | |
| `allow_cloud_audio_upload` | bool | 关 | 选云端后端时必须显式打开（隐私闸门） |
| `show_timings` | bool | 关 | 浮窗显示分段耗时（调试用） |
| `onboarding_done` | bool | false | 设置里可以「重新引导」 |

---

## 8. 时序图

### 8.1 首次启动（本机 MLX）

```mermaid
sequenceDiagram
  participant U as 用户
  participant UI as 引导 UI
  participant BM as BackendManager
  participant MS as ModelStore
  participant SUP as SidecarSupervisor
  participant SC as MLX sidecar
  U->>UI: 首次打开
  UI->>BM: backend_detect_hardware()
  BM-->>UI: HardwareInfo{arm64, mem 16GB, disk 120GB}
  UI-->>U: 推荐「本机 · Qwen3-ASR-0.6B」
  U->>UI: 选本机 → 选模型
  UI->>MS: model_locate(model_id)
  MS-->>UI: NotFound(已搜索 4 个路径)
  U->>UI: 下载
  UI->>MS: model_download(model_id, mirror)
  loop 进度
    MS-->>UI: backend://status {downloading, progress, eta_ms}
  end
  MS->>MS: SHA256 校验 + rename
  MS->>BM: ModelReady(path)
  BM->>SUP: spawn(sidecar, model_path, port=0)
  SUP->>SC: 启动子进程，stdout 回报端口
  loop 直到 ready
    BM->>SC: GET /health
    SC-->>BM: {state: loading, progress: 0.6}
    BM-->>UI: backend://status {loading}
  end
  BM->>SC: POST /v1/audio/transcriptions (1s 静音预热)
  BM-->>UI: backend://status {ready}
  U->>UI: 按右 Option 说一句
  UI->>BM: (经 dictation worker) transcribe
  BM-->>UI: AsrResult{text, timings}
  U->>UI: 完成
  UI->>BM: settings_update {onboarding_done: true}
```

### 8.2 正常听写

```mermaid
sequenceDiagram
  participant HK as CGEventTap
  participant DW as dictation worker
  participant BM as BackendManager
  participant B as AsrBackend(当前)
  participant KB as KB(M2)
  participant L as LlmBackend
  participant P as Paste
  HK->>DW: HotkeyDown(t0, front_app)
  DW->>BM: prepare() 幂等 + 读 HealthCache=ready
  DW->>KB: select_hotwords(context) → Top-K
  HK->>DW: HotkeyUp
  DW->>BM: transcribe(AsrRequest{pcm, lang:zh, prompt, hotwords})
  BM->>B: transcribe
  B-->>BM: AsrResult{text, segments, timings}
  BM-->>DW: AsrResult
  DW->>KB: rewrite(text) → 高置信替换 + 中置信卡片
  opt polish_enabled 且 LLM ready
    DW->>L: chat(ChatRequest, timeout 3s)
    L-->>DW: 润色文本 / 超时则用原文
  end
  DW->>P: CGEvent Cmd+V(front_app 校验)
```

### 8.3 加载中按下热键

```mermaid
sequenceDiagram
  participant U as 用户
  participant DW as dictation worker
  participant BM as BackendManager
  participant SC as sidecar
  participant W as WhisperInProc
  participant HUD as 浮窗
  U->>DW: 按下右 Option
  DW->>BM: status()
  BM-->>DW: loading(eta 6s)
  DW->>HUD: 模型加载中，说完会自动识别
  DW->>DW: 录音写入 AudioBuffer
  U->>DW: 松手(录了 4s)
  DW->>BM: transcribe_when_ready(req, max=load_wait_max_s)
  alt 等待内 ready
    SC-->>BM: health ready
    BM->>SC: transcribe
    SC-->>DW: 结果 → 粘贴
  else 超时且 fallback_policy=ask
    DW->>HUD: 确认卡片: 用本地识别 / 继续等待
    HUD-->>DW: 用户点「用本地识别」
    BM->>W: transcribe(同一段 PCM)
    W-->>DW: 结果 → 粘贴(前台 App 校验)，HUD 标「本地识别」
  else 超时且 never
    DW->>DW: 存入待识别队列
    DW->>HUD: 录音已保存，可稍后重新识别
  end
```

### 8.4 用户自填地址断线 → 确认降级 → 恢复

```mermaid
sequenceDiagram
  participant BM as BackendManager
  participant LAN as 3090 服务器
  participant W as WhisperInProc
  participant UI as 浮窗/菜单栏
  participant U as 用户
  participant DW as dictation worker
  BM->>LAN: GET /health (轮询)
  LAN--xBM: 超时
  BM->>LAN: 重试(第 2 次)
  LAN--xBM: 超时
  BM->>UI: status unavailable, E_CONNECT
  DW->>BM: 用户按热键, transcribe
  BM->>LAN: 立即探测
  LAN--xBM: 失败
  DW->>DW: 录音继续缓存
  BM->>UI: status awaiting_fallback_confirm
  UI->>U: 连接不上 3090: 用本地识别 / 稍后重试 / 检查设置
  alt 用本地识别
    U->>UI: 确认(可勾选记住)
    UI->>BM: backend_fallback_decide(local, remember)
    BM->>W: transcribe(缓存的 PCM)
    W-->>DW: 结果, 标注本地识别
    BM->>UI: status degraded_local
  else 稍后重试
    U->>UI: 稍后重试
    UI->>BM: backend_fallback_decide(retry_later, remember)
    BM->>DW: 录音入待识别队列
  end
  loop 退避 1/2/4…30s
    BM->>LAN: GET /health
  end
  LAN-->>BM: ready
  BM->>UI: status ready, 收起确认卡片
  Note over BM,UI: 队列中的录音不自动粘贴, 在历史中手动取用
```

### 8.5 切换模型

```mermaid
sequenceDiagram
  participant U as 用户
  participant SET as 设置页
  participant BM as BackendManager
  participant MS as ModelStore
  participant OLD as 旧后端
  participant NEW as 新后端
  U->>SET: 选 Qwen3-ASR-1.7B
  SET->>BM: backend_switch(asr, {kind, model})
  BM->>MS: model_locate / 必要时 download
  BM->>NEW: prepare()（旧后端继续服务）
  NEW-->>BM: ready
  BM->>BM: 原子切换路由 Arc<dyn AsrBackend>
  BM->>OLD: 正在进行的请求完成后 unload()
  BM-->>SET: backend://status {ready, model: 1.7B}
  Note over BM: 新模型 prepare 失败 → 保持旧后端，返回 E_SWITCH_FAILED
```

> 优化点：**先加载新的、再卸载旧的**（make-before-break），切换期间听写不中断。内存不足时（旧+新 > 可用内存的 70%，估计阈值）改为先卸后装，并提示「切换期间约 N 秒将使用本地 whisper」。

---

## 9. 模块 I/O 表

| 来源 → 目标 | 数据 | 类型 | 频率 |
|---|---|---|---|
| hotkey → dictation worker | 按下/松开、时间戳、前台 App bundle id | `HotkeyEvent` | 每次热键 |
| audio → AudioBuffer | 16kHz mono f32 PCM | `Vec<f32>` | 录音时持续 |
| worker → BM | 识别请求 | `AsrRequest` | 每次松手 |
| worker → BM | 预热 | `PrepareOpts{reason: Hotkey}` | 每次按下 |
| BM → backend(HTTP) | multipart wav + 参数 | `/v1/audio/transcriptions` | 每次识别 |
| backend → BM | 文本、分段、耗时 | `AsrResult` | 每次识别 |
| BM → HealthCache | 状态快照 | `BackendStatus` | 轮询 / 事件 |
| BM → UI | 状态变化 | Tauri event `backend://status` | 状态变化或进度（≤4Hz） |
| ModelStore → UI | 下载进度 | `backend://status`（downloading） | ≤4Hz |
| UI → BM | 配置、切换、测试 | Tauri 命令（§10.1） | 用户操作 |
| SidecarSupervisor → sidecar | 启动参数 | CLI args + env | 启动时 |
| sidecar → Supervisor | 端口、就绪、日志 | stdout 首行 JSON + stderr | 启动时/持续 |
| worker → KB | 原始文本、热词上下文 | 见 KB_DESIGN §7 | 每次识别 |
| worker → 待识别队列 | 失败音频 + 元数据 | `PendingAudio` | 失败时 |

---

## 10. API

### 10.1 Tauri 命令（参数一律 snake_case）

| 命令 | 参数 | 返回 |
|---|---|---|
| `backend_status` | `{ role?: "asr"\|"llm" }` | `BackendStatus[]` |
| `backend_detect_hardware` | — | `HardwareInfo` |
| `backend_recommend` | `{ hardware: HardwareInfo }` | `Recommendation[]` |
| `backend_test_connection` | `{ kind, endpoint, api_key?, model }` | `TestReport{ steps[], rtt_ms, error? }` |
| `backend_switch` | `{ role, kind, model, endpoint?, api_key? }` | `BackendStatus`（异步，后续看事件） |
| `backend_prepare` | `{ role }` | `()` |
| `backend_unload` | `{ role }` | `()` |
| `backend_retry_now` | `{ role }` | `()` |
| `backend_fallback_decide` | `{ role, decision: "local"\|"retry_later"\|"open_settings", remember: bool }` | `()`（`remember` 写入 `fallback_policy`） |
| `model_manifest` | — | `ModelManifest` |
| `model_locate` | `{ model_id }` | `LocateResult{ found, path?, searched_paths[] }` |
| `model_download` | `{ model_id, mirror? }` | `download_id` |
| `model_download_control` | `{ download_id, action: "pause"\|"resume"\|"cancel" }` | `()` |
| `model_import_dir` | `{ dir, copy_to_cache: bool }` | `ImportReport{ matched[], missing[], bad_hash[] }` |
| `model_verify` | `{ model_id }` | `VerifyReport` |
| `pending_audio_list` | — | `PendingAudio[]` |
| `pending_audio_retranscribe` | `{ id, use_backend? }` | `AsrResult` |
| `onboarding_try_once` | `{ max_secs: u32 }` | `AsrResult`（含 timings） |

API Key 只走 `backend_test_connection`/`backend_switch` 写入钥匙串，**任何命令都不返回明文 key**。

### 10.2 事件 `backend://status`

```json
{
  "role": "asr",
  "backend_id": "mlx_sidecar:qwen3-asr-0.6b",
  "kind": "mlx_sidecar",
  "state": "loading",
  "model": "qwen3-asr-0.6b",
  "progress": 0.62,
  "eta_ms": 4000,
  "eta_is_estimate": true,
  "error": null,
  "retry_in_ms": null,
  "fallback_active": false,
  "updated_at": "2026-10-16T07:55:00Z",
  "seq": 1842
}
```
`seq` 单调递增，前端丢弃乱序事件。

### 10.3 sidecar / 后端 HTTP API

**`GET /health`**（我们的 sidecar 必须实现；第三方服务没有就回落 `/v1/models`）
```json
{ "state": "loading|ready|error", "model": "qwen3-asr-0.6b",
  "progress": 0.6, "eta_ms": 5000,
  "error": null, "version": "0.1.0",
  "device": "mlx-metal", "mem_mb": 2100 }
```
**`GET /v1/status/stream`**（SSE，可选）：推同样的对象，有它就不用轮询。

**`POST /v1/audio/transcriptions`**（OpenAI 兼容，multipart）
| 字段 | 说明 |
|---|---|
| `file` | wav 16kHz mono |
| `model` | 模型名 |
| `language` | `zh` |
| `prompt` | initial_prompt：「以下是简体中文的句子。」+ 热词 |
| `response_format` | `verbose_json` |
| `hotwords`（扩展） | 逗号分隔；Qwen3-ASR context bias。服务端不认这个字段时会忽略，信息靠 `prompt` 兜底 |

响应：`{ "text": "...", "segments": [...], "language": "zh", "x_timings": { "decode_ms": 812 } }`

**`POST /v1/chat/completions`**：标准 OpenAI，`stream:false`，润色 prompt 见 KB_DESIGN §10。

**sidecar 进程约定**
- 启动：`smartvoice-asr-mlx --model <path> --port 0 --host 127.0.0.1 --token <随机>`
- stdout 首行：`{"event":"listening","port":53817}`
- 所有请求带 `Authorization: Bearer <token>`，防止本机其他进程调用。
- **LAN 同样要求 token**：允许纯 HTTP，但 `lan_server` 在没有 token 时拒绝保存配置（`E_LAN_TOKEN_REQUIRED`）；SGLang/vLLM 用 `--api-key <token>` 启动即可。
- 父进程退出时 sidecar 也退出（stdin EOF 检测，加上 Supervisor kill-on-drop）。

### 10.4 Rust 结构体

```rust
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum BackendState { Unconfigured, Downloading, Loading, Ready, IdleUnloaded, Unavailable, AwaitingFallbackConfirm, DegradedLocal }

#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum FallbackPolicy { Ask, Always, Never }

#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind { WhisperInproc, MlxSidecar, LanServer, CloudOpenai, Ollama }

#[derive(Serialize, Clone)]
pub struct BackendStatus {
    pub role: Role, pub backend_id: String, pub kind: BackendKind,
    pub state: BackendState, pub model: Option<String>,
    pub progress: Option<f32>, pub eta_ms: Option<u64>, pub eta_is_estimate: bool,
    pub error: Option<BackendErrorInfo>, pub retry_in_ms: Option<u64>,
    pub fallback_active: bool, pub updated_at: DateTime<Utc>, pub seq: u64,
}

pub struct AsrRequest {
    pub pcm: Arc<[f32]>, pub sample_rate: u32, pub language: String,
    pub initial_prompt: Option<String>, pub hotwords: Vec<String>,
    pub deadline: Instant, pub session_id: Uuid,
}

#[derive(Serialize)]
pub struct AsrResult {
    pub text: String, pub segments: Vec<Segment>, pub backend_id: String,
    pub used_fallback: bool, pub timings: Timings,
}

#[derive(Serialize, Default)]
pub struct Timings { pub record_ms: u64, pub wait_ready_ms: u64, pub upload_ms: u64,
    pub asr_ms: u64, pub kb_ms: u64, pub polish_ms: u64, pub total_ms: u64 }

#[derive(Serialize)]
pub struct BackendErrorInfo { pub code: ErrorCode, pub message_zh: String, pub detail: String, pub actions: Vec<UserAction> }

pub struct PendingAudio { pub id: Uuid, pub created_at: DateTime<Utc>, pub path: PathBuf,
    pub duration_ms: u64, pub front_app: Option<String>, pub last_error: ErrorCode }
```

### 10.5 模型清单 JSON（优化点）

内置一份在应用资源里，可以从 GitHub Release 拉更新（开关 `manifest_auto_update`，默认关，只在用户点「检查更新」时拉）。

```json
{
  "schema": 1,
  "models": [
    {
      "id": "qwen3-asr-0.6b-mlx-4bit",
      "display_name": "Qwen3-ASR 0.6B（MLX 4bit）",
      "role": "asr",
      "backend_kinds": ["mlx_sidecar"],
      "platforms": ["macos-aarch64"],
      "min_mem_mb": 8192,
      "mem_estimate_mb": 2000,
      "size_bytes": 0,
      "speed_hint": "待实测",
      "languages": ["zh", "en"],
      "supports_hotwords": true,
      "files": [
        { "name": "model.safetensors", "url": "https://huggingface.co/<repo>/resolve/main/model.safetensors",
          "sha256": "<待填>", "size_bytes": 0 }
      ],
      "mirrors": ["huggingface", "hf_mirror"],
      "license": "Apache-2.0",
      "estimates_note": "体积/内存为估计值"
    },
    {
      "id": "ggml-base", "role": "asr", "backend_kinds": ["whisper_inproc"],
      "platforms": ["*"], "files": [{ "name": "ggml-base.bin", "sha256": "<待填>" }]
    }
  ]
}
```
推荐逻辑（`backend_recommend`）只读清单里的 `platforms/min_mem_mb`，加新模型不用改代码。

---

## 11. 错误码与用户文案

| 码 | 触发 | 用户文案 | 操作按钮 |
|---|---|---|---|
| `E_NOT_CONFIGURED` | 未选后端 | 还没设置识别模型 | 开始设置 |
| `E_MODEL_NOT_FOUND` | 4 个路径都没有 | 没找到模型文件（已查找 {n} 个位置） | 下载 / 导入目录 |
| `E_HASH_MISMATCH` | 校验失败 | 模型文件 {file} 校验失败，可能下载不完整 | 重新下载此文件 |
| `E_DISK_FULL` | 空间不足 | 磁盘空间不足：需要约 {need} | 打开存储设置 |
| `E_DOWNLOAD_NETWORK` | 下载中断 | 下载中断，已保存进度 | 继续 / 换镜像 |
| `E_SIDECAR_SPAWN` | 进程起不来 | 本地模型服务无法启动 | 查看日志 / 换模型 |
| `E_SIDECAR_CRASH_LOOP` | 5 分钟内崩溃 3 次 | 本地模型服务多次意外退出，已停止自动重启 | 重试 / 换模型 |
| `E_LOAD_TIMEOUT` | 加载超时 | 模型加载超时 | 重试 |
| `E_OOM` | 内存不足 | 内存不足，建议换更小的模型 | 换模型 |
| `E_UNSUPPORTED_PLATFORM` | 非 Apple Silicon 选 MLX | 这台 Mac 不支持 MLX，请选择 whisper 或局域网服务器 | 返回选择 |
| `E_CONNECT` | 用户自填 api_url 连接失败 | 连接不上「{name}」（{api_url}）：{reason} | 用本地识别（需确认）/ 稍后重试 / 检查设置 |
| `E_LAN_TOKEN_REQUIRED` | LAN 走 HTTP 但没填 token | 局域网服务需要设置访问 token | 填写 token |
| `E_FALLBACK_UNAVAILABLE` | 需要降级但本地没有 whisper 模型 | 本地也没有可用模型，录音已保存 | 下载本地模型 / 检查设置 |
| `E_TLS` | 证书错误 | 服务器证书无效 | 查看详情 |
| `E_AUTH` | 401/403 | API Key 无效或没有权限 | 修改 Key |
| `E_MODEL_UNAVAILABLE` | /v1/models 没有目标模型 | 服务器上没有模型 {model} | 选择可用模型 |
| `E_RATE_LIMIT` | 429 | 云端请求过于频繁，稍后重试 | — |
| `E_TIMEOUT` | 请求超过 deadline | 识别超时 | 用本地重试 |
| `E_BAD_RESPONSE` | 解析失败 | 服务器返回了无法识别的结果 | 查看详情 |
| `E_SWITCH_FAILED` | 新模型加载失败 | 切换失败，已保留原来的模型 | 查看详情 |
| `E_CLOUD_NOT_ALLOWED` | 云端未打开上传开关 | 使用云端需要允许上传音频 | 打开设置 |

`detail` 只出现在「查看详情」和日志里，不出现在通知里。日志里会脱敏掉 key 和 token。

---

## 12. 隐私说明

1. 本机后端（whisper / MLX）：音频不离开本机；sidecar 只监听 `127.0.0.1`，请求带随机 token。
2. 局域网：允许 HTTP，但**必须带 token**；引导里提示「HTTP 下音频明文传输，仅在可信网络使用」；也支持 HTTPS 和自签证书指纹（pin，可选）。
3. 云端：必须打开 `allow_cloud_audio_upload`，状态点菜单里常显「云端」标签。
4. API Key：只存在 macOS 钥匙串（`SmartVoice / asr-api-key`、`llm-api-key`），和 `local-db-key` 同一机制。
5. 待识别音频：存在 `~/Library/Application Support/smartvoice/pending/`，`encrypt_local_data` 开启时用 SQLCipher 同一密钥加密，过期（默认 7 天）自动删除；设置里有「立即清空」。
6. 硬件检测结果只在本地使用，不上报。

---

## 13. 测试计划与验收标准

**单元/集成（CI，macOS + Linux）**
- 状态机：每条转移都有表驱动测试，覆盖退避节奏、2 次失败才判不可用、崩溃循环判定。
- `MockAsrBackend`（可控延迟、失败、加载进度）驱动热键时刻的 4 条分支（§6.2）。
- 模型路径解析：4 级优先级，加上 env 覆盖、坏文件跳过。
- 下载：本地 HTTP server 模拟 Range、断线、hash 错误；`.part` 续传正确。
- HTTP 客户端：对 vLLM/SGLang/OpenAI 的响应样例做契约测试；没有 `/health` 时回落到 `/v1/models`。
- 事件：`seq` 单调、进度节流 ≤4Hz。

**手动（用户 Mac + 3090）**
| # | 场景 | 验收 |
|---|---|---|
| A1 | 首次启动，已离线有 ggml-base | 不触发下载，显示「已找到：路径」 |
| A2 | 引导选 Qwen3-ASR-0.6B 下载，中途断网再恢复 | 从断点继续，校验通过，状态点从黄变绿 |
| A3 | 试一句 | 显示文本和 6 段耗时 |
| A4 | 启动后立即按热键说话 | 不丢话，浮窗提示加载中，就绪后自动粘贴 |
| A5 | 3090 服务器关机后按热键 | ≤2 次轮询内变红；弹确认卡片，**没确认前不降级**，录音不丢；确认后本地识别成功；开机后自动变绿，卡片收起 |
| A5b | 勾选「记住我的选择」 | 下次直接按选择执行；设置里改回 `ask` 后恢复询问 |
| A6 | fallback_policy=never 再断线 | 音频进待识别队列，恢复后可以重新识别 |
| A7 | 设置里切换模型 | 切换期间听写可用（make-before-break），失败保留旧模型 |
| A8 | kill -9 sidecar | 自动重启 1 次；连续 3 次后停止并提示 |
| A9 | 空闲卸载 5 分钟 | 内存释放；下次按热键自动加载 |
| A10 | 等待期间切换 App | 不盲粘贴，弹「已复制到剪贴板」 |
| A12 | 云端未开上传同意开关 | 无法保存或使用云端后端，提示 E_CLOUD_NOT_ALLOWED |
| A11 | 所有开关逐个关掉 | 行为回到 M1（进程内 whisper），无回归 |

**性能指标（目标，估计值，需实测确认）**：就绪状态下热键到粘贴的额外开销 <50ms（BM 路由 + 读缓存）；状态事件延迟 <200ms；sidecar 冷启动时间以 Mac 实测为准，并写回清单的 `speed_hint`。

---

## 14. 实施里程碑

| 里程碑 | 内容 | crate / 目录 | PR |
|---|---|---|---|
| B1 | `AsrBackend`/`LlmBackend` trait；把现有 whisper 和 Ollama 改成适配器；`BackendManager` + `HealthCache` + 状态机 + `backend://status`；Mock 测试 | `src-tauri/src/backend/{mod,manager,state,whisper,ollama}.rs`（之后可以拆成 workspace crate `smartvoice-backend`） | PR #5（纯重构，行为不变） |
| B2 | 统一 `OpenAiCompatClient`（本机/LAN/云，v1 全部支持）、`/health` 回落、退避、**确认降级**（`awaiting_fallback_confirm` + `fallback_policy`）、LAN token 校验、云端上传同意开关、待识别队列、钥匙串 key | `backend/openai_http.rs`、`backend/fallback.rs`、`pending.rs` | PR #6 |
| B3 | `ModelStore`：清单 JSON、4 级路径解析、断点续传、SHA256、导入目录 | `src-tauri/src/models/` | PR #7 |
| B4 | MLX sidecar：Supervisor（端口、token、崩溃循环）；**打包 sglang-omni 原生 MLX 运行时**（Apache-2.0，附 LICENSE/NOTICE）+ 薄适配层；默认 Qwen3-ASR-0.6B；打包为 Tauri `externalBin` | `sidecar/asr-mlx/`、`backend/sidecar.rs` | PR #8 |
| B5 | 前端：首次引导 3 步、菜单栏状态点、浮窗文案、设置页「模型后端」 | `src/onboarding/`、`src/settings/backend/`、tray | PR #9 |
| B6 | 预热、空闲卸载、内存压力、make-before-break 切换、通知去重 | `backend/lifecycle.rs` | PR #10 |
| B8 | **评测：Qwen3-ASR 0.6B vs 1.7B(-8bit)**（Mac MLX 和 3090 各测：实体准确率、CER、RTF、冷启动、常驻内存），用专有名词评测集；按结果决定 Apple Silicon 的默认推荐 | `eval/asr_compare/` | PR #12 |
| B7 | 3090 部署说明（SGLang/vLLM 启动命令、Qwen3-ASR、润色 LLM）和连接测试实测 | `docs/LAN_SERVER.md` | PR #11 |

顺序理由：B1 不改变行为，可以先合并；B2+B3 合并后就能用 3090；B4 依赖 Mac 实测，放在后面。PR #4 的 polish 设置在 B1 并入 `llm_*`。

边说边出字不另起 B 编号。它使用 B4 的 sglang-omni sidecar，PR 顺序写在 [streaming/STREAMING_TECH_DESIGN.md](streaming/STREAMING_TECH_DESIGN.md) §19。那一组改动不把流式重新标成 M5。

---

## 15. 已定决策（2026-10-16）

| # | 决策 | 落点 |
|---|---|---|
| 1 | 用户自填 api_url 的后端不可达时明确报错并给操作；**降级本地必须经用户确认**，可以记住选择 | §4.1、§4.2、§4.4、§6.2、§8.3、§8.4、§11 |
| 2 | 恢复后的录音不自动粘贴 | §6.2 |
| 3 | Mac 本地服务直接用 sglang-omni 原生 MLX 运行时（Apache-2.0）；mlx-audio 只作备注 | §3.1、B4 |
| 4 | 开发默认 Qwen3-ASR-0.6B；后续评测 0.6B 和 1.7B | §7、B8 |
| 5 | 空闲卸载默认关 | §6.4、§7 |
| 6 | 本机 / 局域网 / 云 v1 都支持，同一个 OpenAI 兼容客户端；保留云端上传同意开关 | §3、B2 |
| 7 | 局域网允许 HTTP，但必须带 token | §10.3、§11、§12 |
| 8 | 模型清单在线更新默认关 | §7、§10.5 |
