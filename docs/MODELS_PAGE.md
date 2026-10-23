# 「模型与后端」页改版（已确认）

设计稿：`docs/ui/mockup/models.html?theme=light|dark&svc=asr|llm|tts&src=local|lan|cloud[&down=0|1][&dialog=1]`
设计截图：`docs/ui/shots/models_*.png`（1280×800）。页面里的数据都是示例。
实现截图：`docs/ui/shots/impl_models_*.png`（Vite + `__SV_MOCK_INVOKE__`）。目录布局（未完成下载、目录名、可直接作为 `--model`、本地自定义）见 `impl_models_layout_light.png`、`impl_models_layout_dark.png`。

## 1. 布局
三栏：应用侧栏（沿用现有导航）｜服务子栏（248）｜主区。
- **顶部右侧**：服务分段控件「ASR 识别 / LLM 润色 / TTS 朗读（规划中）」。切换后子栏和主区一起切。
- **服务子栏**：后端来源分段「本机 / 局域网 / 云端」→ 服务状态卡（状态点 + 当前模型 · 引擎）→「OpenAI 兼容接口」地址框和复制按钮，下面写鉴权说明 →「本机」硬件信息（芯片 / 内存 / 可用空间 / 加速 / 模型目录）。来源是远程时，这一块换成「本机兜底」摘要 → 开关（启用服务、启动时预热）。
- **主区**：标题，下面一句话说明状态。
  - 本机：「已下载 N」「可下载 N」两组，每组两列卡片网格。下载中的卡片留在「可下载」。LLM 多一组「远程服务」入口卡。
  - 局域网 / 云端：「主用端点」（端点卡 + 备用端点卡）和「本机兜底」（兜底模型卡 + 兜底策略分段：先问我 / 自动切换 / 不切换，默认先问我）。

## 2. 组件与状态
- **模型卡**：名称 + 版本标签（极速 / 均衡 / 高精度 / 4-bit 量化）；徽标（默认、运行中带绿点、本地兜底、规划中）；meta（大小 · 建议内存 · 语种或上下文长度）；能力 chip；操作按钮。
  - 状态：运行中（accent 描边，按钮为重新加载 / 停止 + 校验 / 删除）；已下载未运行（主按钮启动 + 设为默认）；可下载（下载）；下载中（暂停 + 进度条 + 已下 / 总量 · 速度）；规划中（按钮置灰）。
- **端点卡**：主机名 + 类型；等宽字体的 URL；三格指标（认证掩码、延迟、远端模型，掩码单行省略）；鉴权来源和上次健康检查时间；测试连接 / 编辑 / 设为主用 / 删除。徽标分已连接、不可达、备用。
- **不可达横幅**（danger-soft）：写明原因，说明「听写已暂停，不会自动切换」，给出重试和「切到本机兜底…」两个按钮。
- **未完成下载横幅**（amber-soft）：搜索路径里有 `.part` 时显示「发现未完成下载」。清理按钮才删除这些文件，启动时不删。`.git` 里的文件不计入。
- **目录名**：已下载的卡片写「目录 {文件夹名}」。文件夹名来自清单的 `dir`，不是模型 id。客户端不改名。
- **本地自定义**：`models/` 下不在清单里、但能看出是 ggml 或 Hugging Face 权重的子目录，卡片标「本地自定义」，按钮区写「仅列出，未接入」。
- **可直接作为 --model**：`Qwen3-ASR-0.6B-hf` 已在本机时，卡片显示「该目录可直接作为 sglang-omni 的 --model 路径（来源：用户实测确认）」。
- **确认降级弹窗**：说明本次要换成哪个模型、质量可能下降、音频只在本机处理；按钮为取消听写 / 重试局域网 / 用本机兜底（主按钮），另有「本次会话不再询问」。深色主题遮罩为 `rgba(0,0,0,.72)`。录音 HUD 仍用原来的紧凑确认卡，走同一个 `backend_fallback_decide`。
- **TTS**：顶部 amber 虚线提示「规划中」；卡片照常展示但不能操作；接口预留 `/v1/audio/speech`。没有 TTS 后端。

图标是页面内的简单描边 SVG（复制、播放、下载、刷新、删除），不使用 MiniCPM 的素材。

## 3. 和现有类型的对齐
设计稿里曾经建议一套平行字段。落地时复用 main 上已有的 BackendManager，只补页面缺口：

| 设计稿提议 | 实际 |
| --- | --- |
| 新的 `BackendStatus{service, source, state}` | 继续用 `BackendStatus{role, kind, state}`。来源就是 `settings.asr_backend` / `llm_backend`（`whisper_inproc` / `mlx_sidecar` / `ollama` → 本机，`lan_server` → 局域网，`cloud_openai` → 云端）。 |
| `fallback_policy: ask \| auto \| never` | 保持 `ask \| always \| never`。界面文案是先问我 / 自动切换 / 不切换。 |
| `confirm_fallback` | 继续用 `backend_fallback_decide`。弹窗里「本次会话不再询问」只写 `sessionStorage`，`remember` 固定为 false，避免把策略永久改成自动或不切换。 |
| `asr_source` / `llm_source` / `default_model[service]` | 不新增。默认模型仍是 `model_id`、`llm_model`、`fallback_model`。 |
| `HostInfo` | 新增，和原来的 `HardwareInfo` 并存。 |
| `Endpoint` | 新增 `StoredEndpoint`（设置里没有密钥字段）和返回给界面的 `EndpointView`（只有 `secret_hint`）。 |
| 事件 `backend-unreachable` | 不新增。不可达看 `awaiting_fallback_confirm` / `unavailable`。 |
| 下载进度 | 事件名 `model-download`，载荷 `{id, bytes, total, bps, state, error}`。 |

密钥只进钥匙串（账号 `endpoint:{id}`，主用端点还会镜像到原来的 `asr-api-key` / `llm-api-key`）。界面只看到 `sk-…abcd` 或 `…a91f` 这种掩码。不足 8 个字符显示 `••••`。

### 新增命令
`host_info`、`model_catalog`、`omni_status`、`start_model`、`stop_model`、`reload_model`、`set_default_model`、`delete_model`、`verify_model`、`download_model`、`pause_download`、`partial_downloads`、`clear_partial_downloads`、`list_endpoints`、`upsert_endpoint`、`delete_endpoint`、`set_endpoint_secret`、`test_endpoint`。

`omni_status` 返回本机 sglang-omni 子进程阶段：`stopped` / `starting` / `ready` / `failed`，以及中文说明和实际的 `http://127.0.0.1:{port}/v1`。阶段或地址变化时后端发 `omni-status`。开关开着时，模型页也会继续轮询，所以就绪之后变成启动失败会马上换掉旧地址。

### 新增设置字段
`asr_enabled`（默认开）、`tts_enabled`（默认关）、`asr_warmup`（默认开）、`llm_warmup`（默认关）、`endpoints: Vec<StoredEndpoint>`、`local_omni_enabled`（默认关）、`local_omni_model`（默认 `qwen3-asr-0.6b`）。旧的 `settings.json` 仍能读。`asr_backend` 多了 `mlx_sidecar`：只表示本机 sglang-omni 开关打开，整段转写仍用 `fallback_model` 的 whisper，不改 `model_id`，也不移动模型目录。

### 模型目录字段
`ModelSpec` 增加可选的 `display_name`、`variant`、`size_bytes`、`min_mem_gb`、`lang_label`、`context_tokens`、`capabilities`、`planned`、`service`、`engine`、`fallback`。缺省时按 `role` 归到 ASR / LLM。`whisper-tiny` / `whisper-base` 仍不写 `size_bytes`（校验只看 sha1）。`minicpm-o-4.5` 是 `asr+polish`，不进这个页面的目录。

磁盘上每个模型一个文件夹，名字是清单里的 `dir`：`whisper-base/ggml-base.bin`，`Qwen3-ASR-0.6B-hf/`（目录本身就是模型路径，可直接作为 sglang-omni 的 `--model`，来源是用户实测确认）。目录模型写 `layout = "directory"`。`qwen3-asr-0.6b` 的 `sglang_omni_direct` 为 true。`model.json` 可以放在文件夹里，缺失不影响识别。

`model_catalog` 多了 `located_path`、`folder_name`、`direct_note`、`custom`。目录模型的体积按磁盘实测（忽略 `.git` 和 `*.part`），不拿清单里的估算值去拒绝一份已经存在的权重。带 `.git` 的目录删除会被拒绝，避免误删用户的 clone。根目录上的散落文件不参与识别，也不会被移动。

## 4. 暂缓
- HTTP Range 断点续传。暂停会留下 `.part`，下次下载从头写。
- TTS 引擎，以及任何 TTS 命令。
- 不把 sglang-omni 二进制打进应用包。Mac 上用已安装的 `qwen3_asr_server`（或 `SMARTVOICE_SGLANG_OMNI_BIN`）。模型页打开「本机 sglang-omni」或启动 `qwen3-asr-0.6b` 后拉起进程，等 `/health` 就绪再显示真实端口。找不到可执行文件或模型目录时，`start_model` 用中文说明失败，听写继续走 whisper.cpp。未打开该开关时，界面上的 `127.0.0.1:8080` 仍是预留地址，不是正在监听的端口。验证步骤见 `docs/streaming/M1-6_MAC_SMOKE.md`。
- 录音 HUD 不换成整页弹窗，继续用 332×80 上的紧凑确认卡。
