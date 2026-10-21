# 设计文档 / Design docs

原文照录，中文。工程落地见 [../architecture.md](../architecture.md)。

| 文件 | 内容 |
|---|---|
| [REPORT.md](REPORT.md) | 架构与 clean-room 计划，里程碑 M0–M5 |
| [LOCAL_PLAN.md](LOCAL_PLAN.md) | 本地数据与模型档位（ASR + 小文本 LLM；可选 omni） |
| [KB_DESIGN.md](KB_DESIGN.md) | 个人知识库：实体卡片、两阶段检索、自动学习 |

这些文档描述**目标行为**。实现必须 clean-room，见仓库根目录 `CONTRIBUTING.md`。

边说边出字的现行方案不在本目录，见 [../streaming/STREAMING_TECH_DESIGN.md](../streaming/STREAMING_TECH_DESIGN.md)。`REPORT.md` 里把流式放在 M5 的那一句已被该方案取代。
