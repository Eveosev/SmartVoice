# OpenTypeless 个人知识库与两阶段实体检索设计（KB_DESIGN）

> 关联文档：[REPORT.md](REPORT.md)（逆向分析与复刻方案）、[LOCAL_PLAN.md](LOCAL_PLAN.md)（本地优先/数据留存）。对应里程碑 **M2：个人词典 + 知识库 + 两阶段实体检索**。
> 本文所有延迟数字均为**设计目标**，不是实测值。

## 1. 目标与痛点

即兴语音输入时提到特定人名、公司、项目、术语（如"通富微电""PilotDeck"），系统应：
1. **写对**：ASR 阶段就尽量识别正确，识别错了也能在润色前纠正；
2. **补足背景**：仅在需要时，为润色模型提供该名词的简短说明，避免歧义改写；
3. **一致**：跨项目、跨设备、离线都表现一致，用户不必每次向 AI 重新解释。

非目标：听写润色阶段不做长文档问答；不让模型基于卡片"补充事实"。

## 2. 总体架构：RAG 在两个位置起作用

| 位置 | 作用 | 输入 → 输出 |
|---|---|---|
| ① ASR 之前/之中 | 热词 / 偏置提示 | 卡片名称+别名 → ASR hotwords / initial_prompt / 上下文偏置 |
| ② ASR 与润色之间 | 实体检索 + 卡片注入 | 转写文本 → 命中的紧凑实体卡片 → 润色 prompt |

```mermaid
flowchart LR
  A[麦克风 16k PCM] --> B[流式 ASR + 热词偏置]
  B -- 稳定片段 --> C[阶段1: 召回+预取]
  C --> P[(会话候选池)]
  C -- 更新热词 --> B
  K[(本地个人知识库<br/>实体卡片)] --> C
  B -- 完整转写 --> D[阶段2: 校验+消歧+定稿]
  P --> D
  K --> D
  D --> E[润色 LLM]
  B --> E
  E --> F[插入文本]
  F -- 用户修改 --> L[自动学习]
  L --> K
```

## 3. 知识库核心：实体卡片

知识库以**实体卡片**为核心，不是整篇文档。每张卡片：

| 字段 | 说明 | 示例 |
|---|---|---|
| name | 规范写法 | 通富微电 |
| aliases | 别名/简称/英文 | 通富, TFME |
| misrecognitions | 常见误识写法（可自动学习） | 通付微电, 同富微电 |
| description | 一句话说明（≤40 字） | 半导体封测公司，A股上市 |
| project_tags | 所属项目/领域 | 投研, 半导体 |
| links | 可选链接（笔记、网址） | — |
| lang / pinyin | 自动生成的读音键 | tong fu wei dian |

完整文档（笔记、PDF、会议纪要）存在单独的文档库，**只在 Ask anything 模式**下做分块 + 向量检索；听写润色只用卡片。

## 4. 匹配策略

按优先级组合打分：
1. **精确匹配**：name / aliases / misrecognitions，用 Aho-Corasick 自动机一次扫描整段文本（O(n)）。
2. **拼音/发音模糊匹配**：转写文本转拼音（含无声调、平翘舌/前后鼻音等易混音归一化），对 n-gram 窗口做编辑距离；英文用 Double Metaphone。解决同音字、近音字。
3. **向量相似度（补充）**：小型多语言 embedding（如 bge-small/m3 量化版），仅在 1、2 未命中但有候选名词（实体识别出的专名）时启用。

综合分数：`score = w_match·匹配分 + w_ctx·上下文权重 + w_freq·近期使用频率 − 歧义惩罚`。

**上下文加权**：当前前台应用、窗口标题/仓库路径映射到项目标签；同标签卡片加权（如在代码仓库里 PilotDeck 权重更高）。

## 5. 两阶段检索（配合流式 ASR）

### 5.1 阶段 1：流式召回 + 预取（说话过程中）
- **触发**：ASR 标记为 stable/final 的分句，或停顿 ≥ ~300ms。
- **动作**：对新增稳定片段做精确+拼音匹配 → 命中卡片放入**会话候选池**（记录命中位置、原文片段、分数）；把命中名词作为**热词**更新给 ASR，后半句更容易写对。
- **约束**：本阶段**不修改任何文本**，只做预取。
- **去重/缓存**：按 `card_id` 去重；对已处理文本偏移做水位线，只扫描增量；拼音转换结果与匹配结果按片段哈希做 LRU 缓存；热词更新做节流（例如 ≥500ms 一次）并限制热词总数（如 ≤100，按分数截断）。

### 5.2 阶段 2：松手后校验 + 定稿
1. 拿完整转写重新跑一次精确+拼音匹配（文本已很短，代价小）；
2. 候选池中原始片段**已不在最终转写里**的命中（被改写的 partial）→ 丢弃；
3. 补上最后一段新出现的实体；
4. 歧义消解（见 §9）；
5. 选出 Top-N（默认 ≤5）卡片，交给润色 prompt。

### 5.3 降级
流式 ASR 不可用、低端设备或电池模式 → 只在结束时检索（单阶段），结果一致，只是多一步检索延迟。

### 5.4 时序图

```mermaid
sequenceDiagram
  participant U as 用户
  participant A as 流式ASR
  participant R as 实体检索
  participant P as 会话候选池
  participant L as 润色LLM
  U->>A: 按住快捷键，开始说话
  loop 每个稳定片段 / 停顿≥300ms
    A->>R: 稳定片段(增量)
    R->>P: 召回卡片(去重)
    R-->>A: 更新热词
  end
  U->>A: 松开快捷键
  A->>R: 完整转写
  R->>P: 校验：丢弃失效命中，补充新实体
  P->>L: 最终卡片(≤5) + 转写
  L->>U: 插入润色后文本
```

### 5.5 延迟预算（设计目标，非实测）

| 环节 | 目标 |
|---|---|
| 阶段1 单片段匹配（精确+拼音） | < 5 ms |
| 阶段1 向量补充（可选） | < 20 ms |
| 阶段2 校验+消歧 | < 15 ms |
| 卡片注入增加的 prompt 长度 | < 300 tokens |
| 相比"无知识库"增加的端到端延迟 | < 30 ms（流式）/ < 50 ms（降级） |

## 6. 卡片注入润色 prompt 的格式（自写）

```
[参考词条 — 仅用于核对写法，不是用户原话]
- 通富微电（别名：通富、TFME）：半导体封测公司。
- PilotDeck：用户的项目代号，开源桌面工具。

[规则]
1. 若转写中出现与上述词条读音或写法相近的词，统一改为规范写法。
2. 不要把词条说明加入正文，除非用户明确要求"补充说明/介绍一下"。
3. 不得基于词条编造或补充任何事实；不确定时保留原文。
4. 词条与用户语境明显不符时忽略该词条。
```

## 7. 自动学习闭环
- 插入后一段时间内（如 60s）监测用户对插入文本的修改（通过输入法引擎/AT-SPI 或"历史记录里编辑"）；
- 词级 diff：若修改后的词是已有卡片名/别名，或读音高度相似 → 记录 `误识写法 → 正确名词`，写入 `misrecognitions`（需达到次数阈值，如 2 次，或用户一键确认）；
- 新出现的专名 → 生成"建议卡片"，用户在设置里确认；
- 命中统计回写，用于热词排序。全部只在本地。

## 8. 跨设备 / 跨项目
- **单一本地知识库**，每台设备存完整副本（卡片规模小，万级条目 < 10 MB），离线可用；
- **端到端加密同步**（密钥在系统钥匙串，服务器只见密文；可选自建/WebDAV/Syncthing）；冲突以字段级 last-writer-wins + 合并 aliases/misrecognitions 集合；
- **项目标签**区分项目，按应用/仓库/窗口规则自动推断当前项目，用于加权与隐私范围。

## 9. 数据结构（SQLite）

```sql
CREATE TABLE entity_card (
  id TEXT PRIMARY KEY,           -- UUID
  name TEXT NOT NULL,
  description TEXT,
  lang TEXT,
  links TEXT,                    -- JSON 数组
  privacy_scope TEXT DEFAULT 'global', -- global | project_only | never_cloud
  created_at INTEGER, updated_at INTEGER, deleted INTEGER DEFAULT 0
);
CREATE TABLE entity_alias (
  card_id TEXT REFERENCES entity_card(id),
  surface TEXT NOT NULL,
  kind TEXT NOT NULL,            -- alias | misrecognition
  pinyin_key TEXT,               -- 归一化读音键
  source TEXT,                   -- manual | auto_learn | import
  hits INTEGER DEFAULT 0,
  PRIMARY KEY (card_id, surface)
);
CREATE INDEX idx_alias_pinyin ON entity_alias(pinyin_key);
CREATE TABLE project (id TEXT PRIMARY KEY, name TEXT, match_rules TEXT); -- 应用/路径/窗口规则 JSON
CREATE TABLE card_project (card_id TEXT, project_id TEXT, PRIMARY KEY(card_id, project_id));
CREATE TABLE card_embedding (card_id TEXT PRIMARY KEY, model TEXT, vec BLOB);
CREATE TABLE correction_event (
  id INTEGER PRIMARY KEY, history_id TEXT, wrong TEXT, right TEXT,
  card_id TEXT, app TEXT, project_id TEXT, created_at INTEGER, status TEXT -- pending|accepted|rejected
);
CREATE TABLE retrieval_log (     -- 仅本地，用于评估，可设保留期
  history_id TEXT, phase INTEGER, card_id TEXT, score REAL, kept INTEGER, created_at INTEGER
);
-- 文档库（仅 Ask anything）
CREATE TABLE kb_document (id TEXT PRIMARY KEY, title TEXT, path TEXT, project_id TEXT, updated_at INTEGER);
CREATE TABLE kb_chunk (id INTEGER PRIMARY KEY, doc_id TEXT, text TEXT, vec BLOB);
CREATE VIRTUAL TABLE kb_chunk_fts USING fts5(text, content='kb_chunk', content_rowid='id');
```
数据库整体用 SQLCipher 加密（见 LOCAL_PLAN.md）。

## 10. 边界情况与防护
- **歧义名称**（同名不同实体、"小王"）：上下文权重 + 项目标签决定；分差小于阈值时只做写法统一、不注入说明；仍不确定则不注入。
- **项目隐私**：`project_only` 卡片只在该项目上下文中可被检索；`never_cloud` 卡片在使用云端 LLM 兜底时不进入 prompt（只做本地后处理替换）；密码框/黑名单应用不触发检索。
- **错误卡片注入防护**：
  - prompt 规则：只规范写法；仅在用户明确要求时添加简短背景；禁止编造事实；
  - 输出校验：润色结果中若出现卡片 description 的大段文字而用户未要求 → 回退到不含说明的版本；
  - 对比校验：润色后新增的专名必须来自转写或命中卡片，否则标记/回退；
  - 置信度门槛：模糊匹配低分命中只作为热词，不注入 prompt；
  - 一键撤销：结果卡片上显示"已应用词条"，用户可点掉并反馈为误命中（写入 rejected，降权）。
- **热词过多**导致 ASR 偏置过强：按分数截断、项目内优先；发现某热词误触发率高则降权。
- **中英混说、大小写**：英文名保留规范大小写（如 PilotDeck），拼音键与英文 metaphone 并存。

## 11. 评估方案
**测试集**：
- 100–300 条真实/合成口述句（中文、英文、中英混合），覆盖 200+ 个个人实体；包含同音误识、歧义名、无实体对照组；
- 多发音人与 TTS 合成音频，含噪声、语速变化、中英混说与方言口音；按项目划分上下文。

**合成管线（VoxCPM2，离线 GPU）**：
- 用 [OpenBMB VoxCPM2](https://github.com/OpenBMB/VoxCPM)（约 2B、Apache-2.0、30 语 + 中文方言、音色设计/克隆、48 kHz）按 `eval/tts` 的 yaml/jsonl spec 批量合成，再降采样为 SmartVoice 所需的 **16 kHz mono PCM**。
- 后端二选一：本机 `voxcpm` 包，或 vLLM-Omni / Nano-vLLM 的 OpenAI 兼容 `/v1/audio/speech`。
- **在带 NVIDIA GPU 的机器上跑**（例如 RTX 3090 / 24 GB 档），不要放进 CI。CI 只保留 `espeak-ng` 短夹具与 stdlib 指标自测。
- 输出 `manifest.jsonl`：ground-truth 文本、目标实体（如「通富微电」「PilotDeck」）、音色/变体、wav 路径。工程说明见 [eval/README.md](../../eval/README.md)。

**指标**：
- 术语准确率（Entity Accuracy）= 规范写法正确的实体数 / 应出现实体数；
- 实体召回 / 精确率（检索层）；误注入率（无关卡片进入 prompt 的比例）；
- 幻觉率：润色结果中出现原话没有的事实性内容的比例（目标≈0）；
- 整体 WER/CER 变化（不应变差）；由 `eval/scripts/eval_asr.py` 对 ASR 假设打分；
- 端到端延迟增量（对照 §5.5 目标）；
- 自动学习收敛：同一误识第 N 次出现时的纠正率。

**对照实验**：无 KB / 仅热词 / 仅后检索 / 两阶段完整版 / 降级单阶段；本地 ASR（whisper、SenseVoice）与 MiniCPM-o 后端分别测。

## 12. 实施拆分（M2）
1. 卡片 CRUD + 导入导出 CSV + 拼音键生成；
2. 精确/拼音匹配引擎（Rust crate `kb-match`），热词注入 ASR；
3. 结束时单阶段检索 + prompt 注入 + 输出校验；
4. 流式阶段1 + 候选池 + 阶段2 校验；
5. 自动学习（修改监测 → 建议）；
6. 评估脚本与测试集；E2E 加密同步放到 M5。
