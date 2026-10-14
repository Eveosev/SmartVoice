# eval

听写与知识库评估。当前提供 **术语准确率（Entity Accuracy）** 测试集格式与脚本占位。

## 术语准确率

```
Entity Accuracy = 规范写法正确的实体数 / 应出现实体数
```

数据集：`datasets/term-accuracy/*.jsonl`，每行一条口述用例。schema 见 `datasets/term-accuracy/schema.json`。

覆盖：中文 / 英文 / 中英混合、同音误识、歧义名、无实体对照。完整集目标 100–300 句、200+ 实体（M2）。

```bash
python3 eval/scripts/eval_term_accuracy.py \
  --dataset eval/datasets/term-accuracy/sample.jsonl
```

对照：无 KB / 仅热词 / 仅后检索 / 两阶段 / 单阶段降级。ASR 后端与 omni 分开统计。

**里程碑:** 格式与脚本 **M0**；真实评测与音频 **M2 / M5**。
