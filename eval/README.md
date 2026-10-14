# eval

听写与个人知识库评估。分两层：

1. **CI 保底**：stdlib 指标自测 + 术语 JSONL stub + 仓库内 **espeak** 短 WAV（`fixtures/hello_smartvoice.wav`）。不下载 TTS、不跑 GPU。
2. **完整集（GPU 盒，离线）**：用 [VoxCPM2](https://github.com/OpenBMB/VoxCPM) 按 spec 合成多音色 / 方言 / 语速 / 噪声的 16 kHz WAV，再对 SmartVoice ASR 算 WER、CER、术语准确率。

## 管线

```
terms/sentences spec (yaml|json|jsonl)
        │
        ▼
eval/tts/generate.py     ← 仅 NVIDIA GPU 盒（如 RTX 3090）
   backend=local (voxcpm) 或 openai (vLLM-Omni / Nano-vLLM)
        │
        ▼
48 kHz VoxCPM2  →  resample 16 kHz mono  →  optional white noise
        │
        ▼
eval/generated/wavs/*.wav
eval/generated/manifest.jsonl     # utterance + entities + audio + voice/variant
        │
        ▼
SmartVoice ASR (whisper.cpp / 日后 SenseVoice)
        │
        ▼
eval/scripts/eval_asr.py          # WER / CER / Entity Accuracy
```

推荐在本机或实验室 GPU 上跑合成与转写，**不要**放进 GitHub Actions。权重与生成音频均不入库。

## 术语准确率

```
Entity Accuracy = 规范写法正确的实体数 / 应出现实体数
```

数据集：`datasets/term-accuracy/*.jsonl`，每行一条口述用例。schema 见 `datasets/term-accuracy/schema.json`。

覆盖：中文 / 英文 / 中英混合、同音误识、歧义名、无实体对照；完整集再用 VoxCPM2 做多发音人、粤语/四川口音、语速与噪声。目标 100–300 句、200+ 实体（M2）。

样例实体：`通富微电`、`PilotDeck`、`SmartVoice`、`张伟`。

```bash
# CI / 无音频：用 JSONL 里的 asr_hypothesis
python3 eval/scripts/eval_term_accuracy.py \
  --dataset eval/datasets/term-accuracy/sample.jsonl
python3 eval/scripts/eval_asr.py --self-test
python3 eval/scripts/eval_asr.py \
  --manifest eval/datasets/term-accuracy/sample.jsonl

# GPU 盒：合成（见 eval/tts/README.md）后对 ASR 假设打分
python3 eval/scripts/eval_asr.py \
  --manifest eval/generated/manifest.jsonl \
  --hypotheses eval/generated/hypotheses.jsonl
```

`--asr-command` 可接一条会打印转写文本到 stdout 的命令（`{audio}` 替换为 wav 路径）。没有现成 CLI 时先把 SmartVoice 结果写成 hypotheses JSONL。

对照：无 KB / 仅热词 / 仅后检索 / 两阶段 / 单阶段降级。ASR 后端与 omni 分开统计。

## 音频夹具

| 文件 | 来源 | 用途 |
|---|---|---|
| `fixtures/hello_smartvoice.wav` | 本地 `espeak-ng` | CI whisper.cpp 集成测试（保留） |
| `tts/sample_spec.yaml` | 手写评测句 | VoxCPM2 合成输入（可选） |
| `generated/` | GPU 合成，gitignore | 完整术语集 WAV + manifest |

## 第三方

VoxCPM2 是 **Apache-2.0** 可选依赖，见 [THIRD_PARTY.md](../THIRD_PARTY.md) 与 [tts/README.md](tts/README.md)。

**里程碑:** 格式与脚本 **M0 / M1**；VoxCPM2 合成与真实评测 **M2 / M5**。
