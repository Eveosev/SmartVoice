# M1-6 Mac 冒烟：拉起本机 sglang-omni

这一步只确认进程能起来、`/health` 变健康、模型页能看到状态。不测 WebSocket 流式会话（那是 M1-7）。

Linux CI 没有 Metal / MLX，所以这里的步骤要在 Payne 的 Mac 上做。不要移动、改名或复制 `~/.cache/smartvoice/models/` 里的权重。

## 准备

```bash
git fetch origin
git checkout cursor/m1-6-sglang-omni-health-a687
git pull
```

模型目录应已经是：

```text
~/.cache/smartvoice/models/Qwen3-ASR-0.6B-hf/
```

目录里要有 `config.json` 和至少一份非空的 `*.safetensors`。根目录上的散落文件会被忽略，不要为了测试去整理它们。

可执行文件按这个顺序找：

1. 启动参数里的显式路径（应用本身不填）
2. 环境变量 `SMARTVOICE_SGLANG_OMNI_BIN`
3. 和 SmartVoice 可执行文件放在一起的 `qwen3_asr_server` 或 `sglang-omni`
4. `PATH` 里的同名命令
5. macOS 上已安装的 `~/.cache/smartvoice/runtimes/sglang-omni-ef37d93/bin/qwen3_asr_server`

上游二进制是 sglang-omni 的 `qwen3_asr_server`（协议钉在 `ef37d93`），不是 Python cookbook，也不是自写的 `smartvoice-asr-mlx`。

```bash
export SMARTVOICE_SGLANG_OMNI_BIN=/你的路径/qwen3_asr_server
# 或者把 qwen3_asr_server 放进 PATH
```

## 启动

桌面端从仓库根目录：

```bash
cd apps/desktop
npm install
npm run tauri dev
```

打开「模型与后端」→ ASR → 本机。

两种开法，效果一样：

- 打开开关「本机 sglang-omni」（默认关）。
- 或在 `Qwen3-ASR` 卡片上点「启动」。

开关关掉，或卡片上点「停止」，子进程会退出，听写回到 whisper。

## 健康时的日志

stderr 里应先后出现：

```text
smartvoice: sglang-omni starting model=Qwen3-ASR-0.6B-hf dir=/Users/…/.cache/smartvoice/models/Qwen3-ASR-0.6B-hf
smartvoice: sglang-omni ready endpoint=http://127.0.0.1:端口/v1
```

子进程自己的行带前缀 `sglang-omni:`。

模型页应显示：

- 状态「就绪」
- 接口地址就是上面的 `http://127.0.0.1:端口/v1`（端口由进程用 `--port 0` 分配，不要写死 8080）
- 卡片「运行中」

开关开着时页面会听 `omni-status`，并大约每秒再问一次 `omni_status`。进程在就绪之后退出或健康检查失败，状态应从「就绪」变成「正在启动」或「启动失败」，地址不要停在旧端口。不用关掉页面再打开。

可以用浏览器或 curl 看健康检查（把端口换成日志里的）：

```bash
curl -sS "http://127.0.0.1:端口/health"
```

期望 JSON 里有 `"status":"healthy"` 且 `"running":true`。没有 `state` 字段也算就绪。

## 失败时

日志：

```text
smartvoice: sglang-omni failed …
```

模型页状态是「启动失败」，句子是中文原因。听写不应崩溃，整段结果仍走本地 whisper。

常见原因：

- 没找到 `qwen3_asr_server`：提示把 `SMARTVOICE_SGLANG_OMNI_BIN` 指过去。
- 没找到模型目录：`~/.cache/smartvoice/models/Qwen3-ASR-0.6B-hf` 不存在，或缺少 `config.json` / 非空 safetensors。应用不会去搬文件。
- 90 秒内健康检查没通过：提示模型加载超时，听写继续用 whisper。
- 预热（1 秒静音）失败：同样记为启动失败，不切走用户填写的局域网 / 云端地址。

用户自己填的 `api_url` 仍然要确认后才降级，这一步没有改。
