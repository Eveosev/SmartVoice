# Typeless 2.2.0（Linux x64）逆向分析报告与开源复刻方案

> 分析对象：官方 `Typeless-2.2.0-x64.deb`（https://typeless-static.com/desktop-release/），已安装在 `/opt/Typeless`，解包目录 `/workspace/typeless/deb/`，app.asar 解包到 `/workspace/typeless/asar/`。
> 方法：静态分析（包结构、asar 内容、混淆 JS 里的字符串表、原生 .so 的导出符号、随包附带的 Python/配置文件）+ 只读查看本机 `~/.config/Typeless` 的数据库表结构和设置键名（**没有**读取或输出任何 token 或用户内容）。没有抓过网络流量。
> 字符串表提取在 `/workspace/typeless/strings/*.txt`；REA 的 `analyze-javascript-application` 输出在 `rea.json`（见“局限”）。

## 1. 总览

- **形态**：Electron 应用（`package.json` 中 `main: dist/main/index.js`，`type: module`），前端是 React（Vite 打包，`dist/renderer/*.html`），主进程 JS 用 **javascript-obfuscator 做了混淆**（`_0x5d13` 字符串表 + 数组旋转）。
- **核心定位**：**云端**语音转写 + 云端 AI 润色。客户端只负责录音、Opus 压缩、采集上下文、全局热键、文本注入、本地历史记录；识别和改写都在 `api.typeless.com` 完成。客户端里**没有本地 ASR 模型**（没找到 whisper/onnx/ggml 之类的模型文件）。
- **窗口**：`login.html`、`onboarding.html`、`hub.html`（主界面：历史/词典/设置）、`floating-bar.html`（录音悬浮条）、`interactive-card.html`（Ask anything 结果卡片）、`sidebar.html`。

```mermaid
flowchart LR
  subgraph Native["原生助手 (koffi FFI 调用 .so)"]
    KB["libKeyboardHelper.so<br/>evdev 全局热键<br/>(子进程 keyboard-helper-child-process.js)"]
    UT["libUtilHelper.so<br/>音频设备/静音/提示音/权限"]
    CX["libContextHelper.so + typeless-atspi-helper<br/>焦点应用/输入框/可见文本 (AT-SPI)"]
    IN["libInputHelper.so<br/>insertText/insertRichText/选中文本"]
    IME["typeless-ibus-engine / typeless-voice-ime<br/>IBus 语音输入法组件<br/>Unix socket inject.sock"]
    OPUS["libopusenc.so<br/>opusWorker.js (worker 线程)"]
  end
  subgraph Electron
    R["Renderer (React)<br/>floating-bar / hub / card<br/>麦克风采集 (getUserMedia)"]
    M["Main 进程 (混淆)<br/>IPC 路由、任务队列、<br/>RSA+AES 加密上下文"]
    DB[("typeless.db (better-sqlite3 + drizzle)<br/>history_v2 / 词典")]
    ST[("electron-store JSON<br/>app-settings / user-data")]
  end
  subgraph Cloud["api.typeless.com"]
    VF["/ai/voice_flow<br/>转写+润色/翻译/Ask"]
    AUTH["/oauth/* /user/*"]
    MET["/app/metrics_mp → Mixpanel"]
  end
  KB -- 按下/松开 Right Alt --> M
  R -- PCM/WAV --> M --> OPUS --> M
  CX -- audio_context --> M
  M -- "multipart: audio_file(ogg/opus)+加密上下文+mode" --> VF
  VF -- refined_text --> M
  M --> IN --> IME
  M --> DB
  M --> AUTH
  M --> MET
  M -. Sentry .-> S[(sentry.io)]
  M -. electron-updater .-> U[(typeless-static.com/desktop-release, channel latest)]
```

## 2. 各模块与证据

### 2.1 音频采集与编码
- IPC 通道：`audio:get-devices-async`、`audio:mute`/`unmute`/`is-muted`（录音时把后台声音静音，设置项 `enabledMuteBackgroundAudio`），`audio:opus-compress-by-buffer`、`audio:opus-compress-by-audio-id`、`audio:ai-voice-flow`。
- `dist/main/worker/opusWorker.js`：worker 线程，先解析 WAV 头（读取 44 字节头中的采样率/声道/位深），再经 FFI 调用随包的 `resources/lib/libopusenc/.../libopusenc.so`（含完整 libopus），输出 `.ogg`（`audio/ogg`），可配置比特率（`bitrate`/`actualBitrate`）。
- 设置：`enabledOpusCompression`、`dynamicMicrophoneDegradationEnabled`、`selectedMicrophoneDevice`、`preferredBuiltInMicId`。
- 录音存档：`~/.config/Typeless/Recordings`（`APP_RECORDINGS_PATH`），历史记录里存 `audio_local_path`。
- 设备枚举和提示音：`libUtilHelper.so` 导出 `getAudioDevicesJSON(Async)`、`muteAudio`、`playSoundFile`；`dist/renderer/static/wav/*.wav` 是开始/结束提示音。

### 2.2 全局热键
- `dist/main/keyboard-helper-child-process.js` 在独立子进程里用 koffi 加载 `libKeyboardHelper.so`，导出 `startMonitor/stopMonitor/updateTargetShortcuts/processEvents/getKeyboardDeviceList/getKeyboardLayoutInfo/resetPressingKeycodes/setWatcherInterval`，事件消息是 `keyboard-event { keyCode, keyName, isKeydown, pressingKeys }`。
- Linux 上直接读 **evdev（/dev/input）**：启动时检测 `input` 组（`TYPELESS_LINUX_INPUT_GROUP_READY`、`processHasInputGroup`），必要时用 `/bin/sg input` 重启自己；安装脚本写入 `/etc/udev/rules.d/70-uinput-uaccess.rules`（同时开放 `/dev/uinput`，用来模拟按键）。
- 三套快捷键（`featureShortcutBindings`）：`dictation__shortcut`（默认按住 Right Alt）、`translation_mode__shortcut`、`ask_anything__shortcut`；模式里有 `voice_transcript_release`（按住说话，松开结束）。

### 2.3 语音转写 / AI 后端（云端）
- Base URL：`https://api.typeless.com`（设置里还有一个调试用的 `__DEV_API_HOST` 覆盖项）；另有 `getWssApiHost` 和 `wss:` 字符串，说明存在 WebSocket 通道（可能用于流式转写或状态推送，静态分析没法确认它实际承担哪部分功能）。
- 主接口：**`/ai/voice_flow`**（事件名 `ai_voice_flow`），是一次性 **multipart 上传**：`audio_file`（Opus/ogg）+ `mode` + 加密后的 `audio_context` + 语言参数（`selectedLanguages`、`output_language`），返回 `refined_text`（以及 `detected_language` 等字段）。
- 模式（`history_v2.mode`）：`voice_transcript`（听写+润色）、`voice_translation`（翻译，目标语言 `translationModeTargetLanguageCodes`）、`voice_command`（Ask anything：针对选中文本或当前上下文提问/改写，结果显示在 interactive-card 里）。
- **上下文增强**：`audio_context` 包含焦点应用名/bundle id/窗口标题/网页域名、输入框前后文本（`beforeCharsActual/afterCharsActual`）、选中文本、可见文本（`getFocusedVisibleText`）。上传前先做 **RSA-OAEP 包 AES 密钥的信封加密**（`encryptAudioContextAsEnvelope`、`rsa_public_key`、`RSA_PKCS1_OAEP_PADDING`、`getAPIEncryptHeaders`）。服务端还会下发敏感域名黑名单（`/app/get_blacklist_domain`），这些域名不采集上下文。
- 服务端用哪家 ASR/LLM，客户端里看不出来；润色/翻译用的 **prompt 都在服务端，客户端里没有**。
- “按应用切换语气”“个人词典”“自动加词”（`auto_add_dictionary`、`dictionary:word-auto-added`）通过上下文和词典参数实现。另有“编辑追踪”：插入文本后跟踪用户的修改（`track-edit-text:start-track`、`trackEditResult`、`edited_text`），回传服务端用来个性化和自动学词。

### 2.4 文本插入（Linux）
- 首选 **IBus 语音输入法通道**：`typeless-ibus-engine`/`typeless-voice-ime` 注册为 IBus 组件 `org.freedesktop.IBus.TypelessVoiceIME`（`register-voice-ime.sh`、`typeless-voice.conf`），在 `$XDG_RUNTIME_DIR/typeless-voice-ime/inject.sock`（权限 0600，校验 SO_PEERCRED uid）监听；协议操作有 `commit/status/ping/surrounding`，回复有 `FOCUSED_EDITABLE/PASSWORD_FOCUSED/NO_FOCUS/…`，会主动避开密码框（`voice_ime_protocol.py`）。
- 备选：`libInputHelper.so` 的 `insertText/insertRichText/deleteBackward/getSelectedTextBySimulateCopyAsync`（剪贴板 + uinput 模拟粘贴；deb 依赖了 `wl-clipboard`、`libxtst6`），以及 `clipboard:write-text`、`pasteLastTranscript`（托盘菜单“粘贴上次结果”）。
- 上下文读取：`libContextHelper.so` + `typeless-atspi-helper`（AT-SPI 无障碍接口），导出 `getFocusedAppInfo/getFocusedElementInfo/getFocusedElementRelatedContent/getFocusedVisibleText`。
- 其他平台从字符串推断：Windows 是 `ContextHelper.dll`、TSF（`testTSFFunction`）、`winax`；macOS 是 AX API（`/Applications/*.app` 列表）。

### 2.5 存储
- `~/.config/Typeless/typeless.db`（better-sqlite3 + drizzle-orm）：旧表 `history`（refined_text、audio blob、audio_context、detected_language、focused_app_*、edited_text…）和新表 `history_v2`（mode、refined_text、duration、audio_local_path、mode_meta blob、client_metadata blob、audio_context…）。IPC 有 `db:history-*`（list/upsert/delete/cleanup），按 `historyDurationSeconds` 定期清理。
- `app-settings.json`（electron-store）：快捷键、麦克风、语言、翻译目标语言、开机自启、悬浮条、音效、Opus 开关等，键名见 2.1–2.3。
- `user-data.json`/系统密钥环（`password-store=basic`、`libsecret`、`TYPELESS_SKIP_SECRET_STORE`）存 token。词典和历史还会同步到云端（`/dictionary`、`/history` 页面，以及设置同步 `syncLocalSettingsToServerSettings`）。
- 离线/失败重传队列：`queue-v2.json`。

### 2.6 账号 / 套餐
- `/oauth/signin_with_email`、`/oauth/verify_secret_code`（邮箱验证码登录）、`/oauth/signin_with_google`、`/oauth/auth_user_from_google`、`/oauth/refresh_access_token`；`/user/get_user_info`、`/user/traits`、`/user/get_user_surveys`、`/user/submit_survey`。
- 深链 `typeless://`（`/email/success`、`/google/success`、`/plan/success`），付费在网页上完成，回调到客户端；邀请码入口 `INVITE_CODE_ENTRANCE`。额度和套餐由服务端判定。

### 2.7 更新 / 遥测
- `resources/app-update.yml`：`provider: generic, channel: latest, url: https://typeless-static.com/desktop-release/`（electron-updater）。
- 遥测：Mixpanel（经 `/app/metrics_mp` 转发，`mixpanel:track-event`）、Sentry（`@sentry/electron`，ingest.us.sentry.io）、主进程内存上报，以及鼠标/编辑追踪日志 `tracking_edit.log`。

## 3. 局限
- 主进程 JS 混淆过，结论主要依赖字符串表和符号名，请求体的确切字段和 WebSocket 的具体用途**没有经过动态验证**（没抓包，也没有用户账号去发请求）。
- 服务端模型、prompt、计费逻辑都不可见，也不在本次分析范围内。
- REA：已用 `rea analyze-javascript-application /workspace/typeless/asar --json` 跑分析，但 asar 里有 10,504 个 JS 文件（大部分是 node_modules），解析很慢，写报告时还没跑完，结果会写到 `/workspace/typeless/rea.json`。原生 .so 没用 Ghidra 反编译（box 上没装引擎），只看了导出符号；.so 附带了 `.debug` 符号文件，以后需要的话可以深入。
- 本报告**没有**复制任何专有代码、prompt 或密钥（混淆文件里的公钥和 Sentry DSN 都故意没写进来）。

## 4. 开源 clean-room 复刻方案（暂定名 “OpenTypeless”）

**原则**：只参考上面描述的“功能和行为”，不参考任何实现代码、prompt 或资源；自己写 prompt；UI 和图标全部重新设计；默认本地优先、可离线运行。

### 4.1 技术栈
| 层 | 选择 |
|---|---|
| 外壳/UI | **Tauri 2**（Rust + React/TS）：体积小、跨平台；可选 Electron 版本 |
| 录音 | Rust `cpal`（16 kHz mono），VAD 用 `webrtc-vad` 或 Silero VAD（onnx） |
| 本地 ASR | **whisper.cpp**（`whisper-rs`，支持 CUDA/Metal/Vulkan）；可选 sherpa-onnx（SenseVoice/Paraformer，中文效果更好） |
| 云端 ASR（可选） | OpenAI 兼容 `/audio/transcriptions`、Groq、Deepgram 流式、阿里/讯飞，用 provider 插件 |
| 润色 LLM | OpenAI 兼容接口（OpenAI/DeepSeek/Qwen/本地 Ollama/llama.cpp），自写 prompt 模板，按应用设置语气 |
| 全局热键 | Linux：`evdev` crate（input 组/udev 规则）+ X11/Wayland portal 兜底；macOS：CGEventTap；Windows：`SetWindowsHookEx`（统一用 `rdev` 或自己封装） |
| 文本插入 | Linux：IBus/Fcitx5 引擎（commit_text）→ 失败时退回 剪贴板 + `uinput`/`ydotool`/`wtype`/`xdotool`；macOS：AX `AXSelectedText` 写入 / 剪贴板 + Cmd+V；Windows：`SendInput` Unicode / UIA |
| 上下文 | Linux：AT-SPI（`atspi` crate）；macOS：AX API；Windows：UIA（可选、默认关，并做隐私黑名单） |
| 存储 | SQLite（`rusqlite`/`sqlx`）：history、dictionary、snippets；设置用 TOML/JSON；密钥放系统密钥环（`keyring` crate） |
| 更新/遥测 | GitHub Releases + Tauri updater；**默认不做遥测** |

### 4.2 模块划分
`core-audio`（采集/VAD/Opus 可选）· `asr`（trait：本地 whisper / 云端 provider）· `refine`（LLM 管线：清理口头禅 → 加标点 → 按应用语气改写 → 词典替换；翻译模式；Ask 模式）· `hotkey` · `inject`（多后端 + 焦点/密码框检测）· `context`（应用名、选中文本，带开关和黑名单）· `store`（history/dictionary/auto-learn）· `ui`（悬浮条、主窗口、结果卡片、onboarding）。

### 4.3 里程碑
- **M0（1 周）**：仓库/CI，Tauri 外壳，设置存储，托盘。
- **M1 MVP（2–3 周）**：按住 Right Alt 录音 → whisper.cpp 本地转写 → 剪贴板 + 模拟粘贴，Linux X11/Wayland + Windows + macOS 都能用；悬浮条；历史列表。
- **M2（2–3 周）**：个人词典 + 知识库 + 两阶段实体检索；LLM 润色（OpenAI 兼容 + Ollama），自写 prompt，多语言自动检测。详见 [KB_DESIGN.md](KB_DESIGN.md)。
- **M3（2 周）**：翻译模式（独立快捷键、目标语言）；Ask anything（读取选中文本 → LLM → 结果卡片，可一键替换）。
- **M4（2–3 周）**：Linux IBus/Fcitx5 输入法引擎（直接 commit，避开密码框）、AT-SPI 上下文、按应用设置语气；macOS AX、Windows UIA。
- **M5**：流式识别（边说边出字）、编辑后自动学词（只在本地）、导入/导出词典 CSV、打包发布（deb/AppImage/dmg/msi）、可选自建服务端（FastAPI + faster-whisper）。

### 4.3.1 个人知识库与两阶段实体检索（M2）
- RAG 作用于两处：ASR 前/中用知识库词条做热词偏置；ASR 与润色之间做实体检索，把紧凑实体卡片注入润色 prompt。
- 知识库以实体卡片（名称、别名、常见误识、一句话说明、项目标签）为核心；精确别名 + 拼音模糊匹配为主，向量为辅；用户修改自动回写误识写法。
- 流式阶段只召回预取、更新热词，不改文本；松手后校验定稿；低端设备降级为结束时检索。单一本地库、E2E 加密同步、按项目加权。
- 完整设计：[KB_DESIGN.md](KB_DESIGN.md)

### 4.4 MVP 验收
Linux 上按住 Right Alt 说一句中英混合的话，松开后 2 秒内（本地 small/medium 模型 + GPU，或云端）在任意输入框插入带标点的文本；全程可离线；历史可查。
