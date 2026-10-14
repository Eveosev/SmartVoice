# smartvoice-kb

**职责 / Responsibility:** 个人知识库。

- **实体卡片**：name / aliases / misrecognitions / 一句话说明 / 项目标签 / 拼音键
- **匹配**：精确别名（后续 Aho-Corasick）+ 拼音模糊 + 可选向量
- **两阶段检索**：流式阶段只预取与更新热词；松手后校验、消歧、Top-N 注入润色 prompt
- **自动学习**：从用户编辑回写误识（仅本地）

**里程碑 / Milestone:** **M2**（CRUD、单阶段、再升级两阶段）；自动学词完善在 **M5**。E2E 同步在 `smartvoice-sync`。

详见 `docs/design/KB_DESIGN.md`。
