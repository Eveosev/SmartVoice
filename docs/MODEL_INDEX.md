# SmartVoice 模型索引

[打开模型总表（CSV）](../models/index.csv) · [运行时清单](../models/manifest.toml) · [安装与导入](../models/README.md)

总表以本机桌面版本（基线 `e4a808e`）和当前模型清单为准。2026-11-29 调整 Qwen 后共 15 项，其中 8 项用于听写。Qwen3 听写仅收录 MLX 4-bit，润色仅收录 Ollama Q4_K_M。每个发行包对应一个 `model_id`。

## 在 SmartVoice 里能用到哪些模型

| 用途与接入状态 | 数量 | 使用条件 |
| --- | ---: | --- |
| 听写 · 应用内下载 | 6 | Whisper Tiny、Base、Small、Large v3 Turbo 使用 whisper.cpp。SenseVoice-Small 和 Nemotron 3.5 使用共享的 sherpa-onnx 运行库。 |
| 听写 · 导入与本机服务 | 2 | Qwen3-ASR 0.6B、1.7B 的 MLX 4-bit 版。需要导入对应目录并配置兼容的 sglang-omni。本机听写版本的批量定稿路径使用配置的 Whisper 回退模型。 |
| 润色 · Ollama 服务 | 4 | Qwen3 0.6B、1.7B、4B、8B。先在 Ollama 中安装对应的 Q4_K_M 标签，再在模型页选用。默认润色为 1.7B Q4_K_M。 |
| 多模态 · 可选外部端点 | 1 | MiniCPM-o 4.5。在兼容端点上部署后使用；清单没有为它提供内置下载或独立模型卡。 |
| 语音合成 · 规划中 | 2 | CosyVoice2-0.5B、Kokoro-82M，用于朗读。 |

自定义端点由用户提供模型名。扫描到的自定义目录、本机已有的模型文件和已经启用的后端是三种不同状态。[后端接入实现（本机版本）](https://github.com/Eveosev/SmartVoice/blob/e4a808e/crates/core/src/catalog.rs) · [批量定稿与回退](https://github.com/Eveosev/SmartVoice/blob/e4a808e/crates/backend/src/manager.rs)

## 随桌面应用附带的标点模型

| 模型 | 用途 | 语言与验证范围 | 权重 |
| --- | --- | --- | ---: |
| FunASR CT-Transformer INT8 | 在听写最终文本中预测断句和标点 | 上游为中文与英文。SmartVoice 另以普通话、粤语样例验证；尚无独立的粤语标点评测分数。 | 75.5 MB |

该模型在「通用 → 听写自动标点」启用，适用于不同的语音识别后端。[上游模型](https://modelscope.cn/models/iic/punc_ct-transformer_zh-cn-common-vocab272727-pytorch) · [ONNX 量化包](https://github.com/k2-fsa/sherpa-onnx/releases/tag/punctuation-models)

## 读懂语言、质量和大小

**语言。** CSV 中的 `asr_language_codes` 是上游列出的语言代码或语言地区代码，用 `|` 分隔。前三个 Whisper 有 99 个语言标记，其中 `zh` 覆盖中文，未单列 `yue`；Turbo 的 100 个标记含 `yue`。Qwen3-ASR 的 30 种语言已经包括普通话和粤语。Nemotron 的 40 项按语言地区统计，普通话列在 NVIDIA 的 broad-coverage 组。桌面通用设置提供普通话、粤语（SenseVoice）、英语和自动检测；Nemotron 后端可显式指定普通话或英语，也可自动检测。MiniCPM 的语言信息限于来源明确公布的识别评测。文本和合成模型的语言写在 `upstream_languages`。 [Whisper 标记](https://github.com/openai/whisper/blob/main/whisper/tokenizer.py) · [Turbo 配置](https://huggingface.co/openai/whisper-large-v3-turbo/blob/main/generation_config.json) · [Qwen 语种](https://huggingface.co/Qwen/Qwen3-ASR-1.7B) · [NVIDIA 语种分层](https://huggingface.co/nvidia/nemotron-3.5-asr-streaming-0.6b) · [SmartVoice 语言设置](https://github.com/Eveosev/SmartVoice/blob/e4a808e/apps/desktop/src/windows/main/pages/settings/General.tsx)

**识别质量。** 数值越低，错误越少。CER 按字，WER 按词。WSYue 的 MER 对中文按字、英文按词。每个分数都附有数据集、语种和上游来源。同一发布方、同一测试集下的比较最有意义，例如三款早期 Whisper 的普通话表现。不同发布方即便采用 FLEURS，也可能使用不同的文本归一化或解码设置。4-bit 和 INT8 的本地推理质量需对相应权重单独测量。 [Whisper 论文表 13](https://arxiv.org/pdf/2212.04356#page=24) · [Qwen 评测](https://huggingface.co/Qwen/Qwen3-ASR-1.7B#evaluation) · [WSYue 评测](https://aslp-lab.github.io/WenetSpeech-Yue/) · [Nemotron 评测](https://huggingface.co/nvidia/nemotron-3.5-asr-streaming-0.6b#performance)

**SenseVoice 的具体版本。** 应用内下载的是 2025-09-09 的 INT8 包。它来自 ASLP-lab 的 SenseVoice-s-Yue，在 2.18 万小时粤语音频上微调。CSV 引用该微调模型的粤语成绩。部署包本身不输出标点，显示草稿依靠滚动识别。Nemotron 则按 560 ms 分块进行原生流式识别。 [SenseVoice 转换与语言说明](https://k2-fsa.github.io/sherpa/onnx/sense-voice/pretrained.html#sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2025-09-09-chinese-english-japanese-korean-cantonese) · [微调权重及评测](https://huggingface.co/ASLP-lab/WSYue-ASR) · [应用内实现](https://github.com/Eveosev/SmartVoice/tree/e4a808e/crates/backend/src/sherpa)

**大小。** `size_mb` 以十进制 MB 表示（1 GB = 1,000 MB），配合 `size_basis` 阅读。Whisper 是单个 GGML，两个 sherpa-onnx 模型是压缩包，Qwen3-ASR 是主权重文件。已有精确字节数写入 `exact_bytes`；`observed_install_bytes` 是本机模型目录实际文件大小之和，排除 `.git` 和共享运行库。只有清单估值的条目标明“manifest 容量估算”。例如 SenseVoice 下载约 166 MB、安装约 244 MB，Nemotron 下载约 475 MB、安装约 685 MB。Qwen3-ASR-1.7B 4-bit 主权重约 1.60 GB，分发目录约 1.61 GB。 [Whisper 文件](https://huggingface.co/ggerganov/whisper.cpp/tree/main) · [Qwen 1.7B 4-bit 文件](https://huggingface.co/mlx-community/Qwen3-ASR-1.7B-4bit/tree/main)

## 本机验证记录

2026-11-29，在 macOS 上用已安装的 sherpa-onnx 模型运行仓库的 `sherpa_languages` 验收。三个用例通过，分别为 SenseVoice 普通话、SenseVoice 粤语、Nemotron 普通话。两个普通话用例使用同一条 FunASR 录音，粤语用例使用模型包中的 `yue-0.wav`。三个用例均检查草稿输出、最终逐字转写及实际使用的后端。该结果验证两条固定录音的识别路径；开放语料准确率见 CSV 的上游评测。 [验收用例](https://github.com/Eveosev/SmartVoice/blob/e4a808e/crates/backend/tests/sherpa_languages.rs) · [普通话录音](https://github.com/modelscope/FunASR/blob/main/runtime/funasr_api/asr_example.wav)

同日，在桌面启动已导入的 Qwen3-ASR-0.6B 4-bit，经本机 MLX 服务的 `/v1/audio/transcriptions` 转写同一组普通话、粤语录音。两段文本和参考逐字一致，句末均输出句号。1.7B 4-bit 在本机模型页可选，尚未做录音验证。

**Silero VAD** 随音频依赖内置，用于判断何时有人声。当前 v5 ONNX 资源实测为 2,327,524 字节（约 2.33 MB），独立于清单的 15 个条目。它的质量指标是人声漏检率和误检率。 [Silero VAD](https://github.com/snakers4/silero-vad) · [SmartVoice 音频实现](https://github.com/Eveosev/SmartVoice/blob/e4a808e/crates/audio/src/silero.rs)

## 新增或替换模型

1. 在 `models/manifest.toml` 确认稳定的 `id`、角色、引擎、目录和可用的下载地址。新增量化版或不同微调权重时分配独立 ID。
2. Qwen 条目沿用第三代及之后的 Q4 发行包。在 `models/index.csv` 按同一 `model_id` 增加一行。填写官方模型页、实际分发页、接入状态、语言范围及测量对象；语音识别条目明确普通话和粤语状态。有精确字节数时保留原值，有安装实测时再补安装占用。
3. 在 `quality_evidence` 记录“数据集 / 语言 / 指标 / 分数 / 权重版本”，在 `quality_source` 记录可复核的来源。没有该量化版分数时标注“未报告”。端到端录音验收单列于 `local_verification`，并更新 `verified_on`。

`integration` 当前取值为 `in_app_download`（应用内下载）、`import_sidecar`（导入并配置服务）、`ollama_service`（Ollama）、`catalog_only`（仅登记）、`external_endpoint`（外部端点）、`planned`（规划）。CSV 中空的数值表示尚未核实；普粤状态中的 `not_listed` 表示上游未列出，`no_dedicated_token` 表示没有单独语言标记，`unverified` 表示待核实，`n/a` 用于非识别用途。
