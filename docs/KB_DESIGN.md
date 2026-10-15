# SmartVoice M2：个人词典 · 知识库 · 实体检索设计

> 关联文档：[REPORT.md](REPORT.md)、[LOCAL_PLAN.md](LOCAL_PLAN.md)、算法/API 精简版 [KB_ALGORITHM.md](KB_ALGORITHM.md)。  
> 对应仓库：`Eveosev/SmartVoice`（Tauri 2 + Rust）。M1 已完成：右 Option 热键 → whisper.cpp → 剪贴板 Cmd+V。  
> **本文所有延迟数字均为设计目标，不是实测值。**

---

## 0. 文档大纲

| § | 内容 |
|---|---|
| 1 | 目标与非目标 |
| 2 | 端到端系统流程图（麦克风 → 插入） |
| 3 | 一次听写会话时序图 |
| 4 | 离线索引构建流程图 |
| 5 | 算法流水线步骤 0–11（目的 / 输入 / 算法 / 输出 / 延迟预算） |
| 6 | 各模块 API 契约 |
| 7 | 模块间数据流类型表 |
| 8 | 置信度分级与冲突消解 |
| 9 | 打分公式与权重 |
| 10 | 润色 Prompt 模板 |
| 11 | 历史编辑学习闭环 |
| 12 | SQLite / SQLCipher 表结构 |
| 13 | M2 实施顺序 |
| 14 | 评测指标 |

### M2 相对旧稿的已定调整

| 项 | 旧方案 | M2 落地 |
|---|---|---|
| 流式阶段 1 | 边说边召回 | **延后**。whisper.cpp 为松手后整段识别；M2 仅做松手后单阶段检索 |
| 热词 | 说话过程中动态更新 | 录音开始时一次性选 Top-K，写入 `AsrRequest.initial_prompt` / `hotwords` |
| 无 LLM 时 | 只能注入 prompt | **高置信本地写法替换**；中置信等 LLM 可用后再注入 |
| 自动学习 | OS 级编辑监测 | **v1**：历史记录内编辑 + 一键加词；OS 级监测放到后续里程碑 |

---

## 1. 目标与非目标

### 1.1 目标

即兴语音输入提到人名、公司、项目、术语（如「通富微电」「PilotDeck」）时，系统应：

1. **写对**：ASR 阶段用热词偏置尽量写对；写错了也能在润色前按卡片纠正。
2. **统一写法**：同一实体跨会话、跨应用使用规范写法（name），不依赖用户每次解释。
3. **本地优先**：卡片、检索日志、学习事件全部落在本机 SQLCipher；跨设备同步（若启用）端到端加密。
4. **可解释**：每条历史可查看本次命中卡片、分数、是否本地替换 / LLM 注入。

### 1.2 非目标

- 听写润色阶段不做长文档 RAG / 问答（Ask anything 模式另议，用 `kb_document` / `kb_chunk`）。
- 润色模型**不得**基于卡片 description「补充事实」或扩写背景。
- M2 **不做**流式 ASR 边说边召回；**不做**系统级全局编辑追踪。
- 向量检索仅为补充路径，M2 可先 stub，精确 + 拼音为主。

---

## 2. 端到端系统流程图

```mermaid
flowchart TD
  subgraph Capture["采集"]
    MIC[麦克风 16k PCM] --> CAP[smartvoice-audio]
    HK[热键 Press/Release<br/>smartvoice-hotkey] --> CORE[smartvoice-core Engine]
  end

  subgraph BeforeASR["录音开始 · before ASR"]
    CTX[smartvoice-context<br/>前台应用/窗口/路径] --> HOT[热词选取 Top-K]
    KB[(entity_card + alias)] --> HOT
    HOT --> PROMPT[拼 initial_prompt<br/>+ hotwords]
  end

  subgraph ASR["识别"]
    CAP --> WH[whisper.cpp<br/>smartvoice-asr]
    PROMPT --> WH
    WH --> TR[Transcript<br/>text + token conf]
  end

  subgraph Retrieve["松手后 · 单阶段检索"]
    TR --> NORM[文本归一化]
    NORM --> WIN[n-gram 窗口]
    WIN --> AC[Aho-Corasick 精确]
    WIN --> PY[拼音模糊 + 编辑距离]
    AC --> SCORE[打分融合]
    PY --> SCORE
    SCORE --> DIS[冲突消解<br/>带权区间调度]
    DIS --> TIER{置信度分级}
  end

  subgraph Apply["改写 / 润色"]
    TIER -->|高 ≥0.9| REP[本地 RewritePlan]
    TIER -->|中 0.75–0.9| INJ[卡片注入列表 ≤5]
    TIER -->|低| DROP[丢弃 / 仅计热词统计]
    REP --> TEXT1[已替换转写]
    TEXT1 --> LLM{LLM 已配置?}
    INJ --> LLM
    LLM -->|是| POL[smartvoice-llm Polish]
    LLM -->|否| SKIP[跳过润色]
    POL --> VAL[输出校验]
    SKIP --> VAL
    VAL --> OUT[最终文本]
  end

  subgraph Inject["插入与学习"]
    OUT --> INJ2[smartvoice-inject<br/>剪贴板 + Cmd+V]
    OUT --> HIST[(history)]
    OUT --> RLOG[(retrieval_log)]
    HIST --> EDIT[用户在 Hub 历史中修改]
    EDIT --> LEARN[词级 diff 学习]
    LEARN --> KB
  end

  HK -->|Press| BeforeASR
  HK -->|Release| ASR
  CORE --> BeforeASR
  CORE --> Retrieve
  CORE --> Apply
  CORE --> Inject
```

模块职责一句话：

| 模块 | crate | 职责 |
|---|---|---|
| 热键 | `smartvoice-hotkey` | Press → 开始录音；Release → 结束并触发后续管线 |
| 音频 | `smartvoice-audio` | 16 kHz 单声道 PCM |
| 上下文 | `smartvoice-context` | 前台 app / 窗口标题 / 仓库路径 → 项目匹配度 |
| 知识库 | `smartvoice-kb` | 卡片 CRUD、拼音键、索引、匹配、分级、学习 |
| ASR | `smartvoice-asr` | whisper.cpp；消费 hotwords / initial_prompt |
| LLM | `smartvoice-llm` | OpenAI 兼容 / Ollama 润色（可选） |
| 存储 | `smartvoice-storage` | SQLCipher：history、entity_*、retrieval_log… |
| 注入 | `smartvoice-inject` | 剪贴板 + 模拟粘贴 |
| 编排 | `smartvoice-core` | Engine：before ASR / after ASR / before inject |
| UI | `apps/desktop` | Tauri commands + Hub 词典/历史 |

---

## 3. 一次听写会话时序图

```mermaid
sequenceDiagram
  actor U as 用户
  participant HK as hotkey
  participant E as core::Engine
  participant CTX as context
  participant KB as kb::Store+Index
  participant ASR as asr::Whisper
  participant LLM as llm::Polish
  participant INJ as inject
  participant DB as storage
  participant UI as Tauri/Hub

  U->>HK: 按下右 Option
  HK->>E: HotkeyEvent::Press
  E->>E: begin_dictation() 开始录音
  E->>CTX: snapshot()
  CTX-->>E: ContextSnapshot
  E->>KB: select_hotwords(ctx, K=30)
  KB-->>E: HotwordSet { surfaces, prompt_suffix }
  E->>UI: emit dictation-state Recording

  U->>HK: 松开右 Option
  HK->>E: HotkeyEvent::Release
  E->>E: stop capture → AudioChunk
  E->>UI: emit Transcribing
  E->>ASR: transcribe(chunk, AsrRequest{hotwords, initial_prompt, language})
  ASR-->>E: Transcript

  E->>KB: retrieve(transcript, ctx)  %% 单阶段
  KB-->>E: RetrievalOutcome { hits, rewrite, inject_cards, log }

  alt 有高置信 RewritePlan
    E->>E: apply_local_rewrite(transcript, plan)
  end

  opt LLM 已配置且有中置信卡片或需润色
    E->>LLM: polish(PolishRequest)
    LLM-->>E: PolishResponse
    E->>E: validate_polish(before, after, cards)
  end

  E->>INJ: insert_text(final_text)
  INJ-->>U: 光标处粘贴
  E->>DB: insert_history + retrieval_log
  E->>UI: emit Idle + last_text

  opt 用户在历史中改字
    U->>UI: edit history item
    UI->>E: update_history_text / learn_from_edit
    E->>KB: AutoLearn::from_edit → 写 misrecognition / 建议卡片
    KB->>DB: correction_event + entity_alias
  end
```

---

## 4. 离线索引构建流程图

卡片增删改、CSV 导入、学习写入 misrecognition 后触发重建（或增量更新）。

```mermaid
flowchart TD
  CRUD[卡片 CRUD / CSV 导入 / 学习写入] --> LOAD[从 DB 加载全部未删除卡片]
  LOAD --> SURF[展开 surfaces<br/>name + alias + misrecognition]
  SURF --> PINYIN[拼音无声调 + 易混音归一]
  SURF --> META[英文 Double Metaphone]
  PINYIN --> KEYS[SurfaceKey 列表]
  META --> KEYS
  KEYS --> AC[构建 Aho-Corasick<br/>原文字符串]
  KEYS --> INV[构建拼音/发音倒排表<br/>normalized_key → Vec card_id]
  AC --> IDX[MatcherIndex 常驻内存]
  INV --> IDX
  IDX --> READY[供 select_hotwords / retrieve 使用]

  note1[规模目标：万级卡片<br/>索引重建设计目标 &lt; 100 ms]
```

易混音归一（音节级，设计约定）：

| 合并类 | 例 |
|---|---|
| zh/z, ch/c, sh/s | zhong ↔ zong |
| an/ang, en/eng, in/ing | dian ↔ diang |
| n/l, f/h（可配置开关） | ni ↔ li |

---

## 5. 算法流水线步骤 0–11

每步给出：**目的 · 输入 schema · 算法 · 输出 schema · 延迟预算（设计目标）**。

### 步骤 0 — 离线建索引

| | |
|---|---|
| **目的** | 卡片变更后重建内存索引，保证检索 O(n) / O(窗口数) |
| **输入** | `Vec<EntityCard>`（见 §7） |
| **算法** | 展开 surfaces → 拼音键 / Metaphone → AC 自动机 + 倒排表 |
| **输出** | `MatcherIndex`（不序列化；进程内） |
| **延迟预算** | 全量重建 &lt; 100 ms（1 万卡）；增量更新 &lt; 5 ms / 卡 |

### 步骤 1 — 热词选取（录音 Press 时）

| | |
|---|---|
| **目的** | 给 whisper `initial_prompt` / `hotwords`，提高专名首轮识别率 |
| **输入** | `ContextSnapshot` + 全部卡片统计（hits、project_tags） |
| **算法** | `rank = project_match × log(1+recent_hits)`；取 Top-K（默认 K=30）；拼「以下可能出现的名词：A、B、C」接到中文偏置句后 |
| **输出** | `HotwordSet { surfaces: Vec<String>, prompt_suffix: String }` |
| **延迟预算** | &lt; 3 ms |

### 步骤 2 — ASR 识别

| | |
|---|---|
| **目的** | PCM → 转写文本 |
| **输入** | `AudioChunk` + `AsrRequest { language_hint, hotwords, initial_prompt }` |
| **算法** | whisper.cpp 整段推理（M2 无流式） |
| **输出** | `Transcript { text, detected_language, segments[], token_conf? }` |
| **延迟预算** | 依赖模型与时长（不在 KB 预算内）；KB 侧 0 开销 |

### 步骤 3 — 文本归一化

| | |
|---|---|
| **目的** | 统一匹配空间，保留原文偏移以便替换 |
| **输入** | `transcript.text: String` |
| **算法** | 繁→简、全角→半角；匹配用英文小写；记录 `Vec<AlignMap { norm_i, raw_start, raw_end }>` |
| **输出** | `NormalizedText { norm: String, align: Vec<AlignMap> }` |
| **延迟预算** | &lt; 1 ms（≤2k 字） |

### 步骤 4 — 候选片段生成

| | |
|---|---|
| **目的** | 为模糊匹配提供窗口；精确匹配可直接扫全文 |
| **输入** | `NormalizedText` |
| **算法** | 中文滑动窗口长度 2–8 字；英文 1–3 词；过滤纯虚词窗口（可选） |
| **输出** | `Vec<Window { start, end, surface }>`（字节或字符偏移在 norm 空间） |
| **延迟预算** | &lt; 2 ms |

### 步骤 5 — 匹配（两路并行）

| | |
|---|---|
| **目的** | 找出可能对应卡片的区间 |
| **输入** | `NormalizedText` + `MatcherIndex` + `Windows` |
| **算法** | **精确**：AC 扫 norm，命中 name/alias→1.0，misrecognition→0.95。**模糊**：窗口→归一拼音键查倒排；未命中则同长度键音节编辑距离，相似度 ≥0.75 保留；英文比 Metaphone |
| **输出** | `Vec<MatchHit>`（见 §7） |
| **延迟预算** | 精确 &lt; 3 ms；模糊 &lt; 10 ms（设计目标） |

### 步骤 6 — 打分融合

| | |
|---|---|
| **目的** | 综合匹配、上下文、频率、ASR 置信、短窗惩罚 |
| **输入** | `MatchHit` + `ContextSnapshot` + 卡片统计 + 区间 ASR conf |
| **算法** | 见 §9 公式 |
| **输出** | `Vec<ScoredHit>` |
| **延迟预算** | &lt; 1 ms |

### 步骤 7 — 冲突消解

| | |
|---|---|
| **目的** | 重叠区间只留一组；近分歧义则不替换 |
| **输入** | `Vec<ScoredHit>` |
| **算法** | 带权区间调度（DP）；同位置分差 &lt; 0.1 → 标记 `ambiguous`，该处不进入 RewritePlan |
| **输出** | `Vec<ScoredHit>`（`kept=true/false`） |
| **延迟预算** | &lt; 2 ms |

### 步骤 8 — 置信度分级

| | |
|---|---|
| **目的** | 决定本地替换 / LLM 注入 / 丢弃 |
| **输入** | 消解后 `ScoredHit` |
| **算法** | 见 §8 |
| **输出** | `RewritePlan` + `inject_cards: Vec<EntityCard>`（≤5） |
| **延迟预算** | &lt; 0.5 ms |

### 步骤 9 — 本地写法替换

| | |
|---|---|
| **目的** | 无 LLM 也能立刻纠正高置信误识 |
| **输入** | 原始 `transcript` + `RewritePlan` + `align` |
| **算法** | 按 raw 偏移从右到左替换为 `card.name`（保留规范大小写） |
| **输出** | `rewritten: String` |
| **延迟预算** | &lt; 1 ms |

### 步骤 10 — LLM 润色（可选）

| | |
|---|---|
| **目的** | 去口头禅、标点；中置信实体由模型结合语境决定是否改写 |
| **输入** | `PolishRequest`（§7） |
| **算法** | OpenAI 兼容 `POST /v1/chat/completions`；system = `prompts/polish.md` + 参考词条块 |
| **输出** | `PolishResponse { text, model }` |
| **延迟预算** | 模型相关（通常 200–2000 ms）；未配置则跳过 |

### 步骤 11 — 输出校验 + 插入 + 日志

| | |
|---|---|
| **目的** | 防编造；落库；可学习 |
| **输入** | 润色前后文本 + 命中卡片 |
| **算法** | diff：新专名必须来自转写或卡片 name/alias；description 大段出现则回退；然后 inject + 写 history/retrieval_log |
| **输出** | `DictationOutcome` + DB 行 |
| **延迟预算** | 校验 &lt; 2 ms；inject 系统相关 |

**KB 路径合计设计目标（不含 ASR/LLM）**：&lt; 50 ms。

---

## 6. 各模块 API 契约

以下为 M2 **目标公开 API**（可在现有 stub 上演进）。类型均 `Serialize`/`Deserialize`（serde JSON，字段 `snake_case`）。

### 6.1 `smartvoice-kb` — 卡片 CRUD / 拼音 / 导入导出

```rust
// crates/kb — 包名 smartvoice-kb

pub struct KbStore { /* wraps smartvoice_storage::Database */ }

impl KbStore {
    pub fn open(db: smartvoice_storage::Database) -> Self;
    pub fn list_cards(&self, q: CardQuery) -> Result<Vec<EntityCard>, KbError>;
    pub fn get_card(&self, id: &str) -> Result<EntityCard, KbError>;
    pub fn upsert_card(&self, card: EntityCard) -> Result<EntityCard, KbError>;
    pub fn delete_card(&self, id: &str) -> Result<(), KbError>; // soft delete
    pub fn import_csv(&self, csv: &str) -> Result<ImportReport, KbError>;
    pub fn export_csv(&self) -> Result<String, KbError>;
    pub fn rebuild_index(&self) -> Result<Arc<MatcherIndex>, KbError>;
    pub fn index(&self) -> Arc<MatcherIndex>;
}

pub struct CardQuery {
    pub search: Option<String>,      // name/alias 子串
    pub project_id: Option<String>,
    pub include_deleted: bool,
    pub limit: u32,
}

pub struct ImportReport {
    pub inserted: u32,
    pub updated: u32,
    pub skipped: u32,
    pub errors: Vec<String>,
}

/// 拼音工具（可单独测）
pub fn pinyin_key(surface: &str) -> String;           // 无声调，空格分音节
pub fn normalize_confused(pinyin_key: &str) -> String; // 易混音归一
pub fn metaphone_key(surface: &str) -> Option<String>; // 英文
```

CSV 列（导入导出）：`name,aliases,misrecognitions,description,project_tags,lang,privacy_scope`  
`aliases` / `misrecognitions` / `project_tags` 用 `|` 分隔。

### 6.2 `smartvoice-kb` · matcher / index — 匹配与分级

（可同 crate 子模块 `matcher` / `retrieval`，不必拆第二个 crate。）

```rust
pub struct MatcherIndex { /* AC + inverted; not Serialize */ }

pub struct Matcher {
    index: Arc<MatcherIndex>,
    cards: HashMap<String, EntityCard>,
    stats: HashMap<String, CardStats>, // hits, rejects
}

impl Matcher {
    pub fn from_index(index: Arc<MatcherIndex>, cards: Vec<EntityCard>) -> Self;
    pub fn find_exact(&self, norm: &NormalizedText) -> Vec<MatchHit>;
    pub fn find_fuzzy(&self, windows: &[Window]) -> Vec<MatchHit>;
    pub fn score(
        &self,
        hits: Vec<MatchHit>,
        ctx: &ContextSnapshot,
        asr_conf: &[TokenConf],
        weights: &ScoreWeights,
    ) -> Vec<ScoredHit>;
    pub fn resolve_conflicts(&self, scored: Vec<ScoredHit>, amb_eps: f32) -> Vec<ScoredHit>;
    pub fn tier(&self, scored: &[ScoredHit], cfg: &TierConfig) -> RetrievalOutcome;
}

pub struct RetrievalPipeline {
    matcher: Matcher,
    weights: ScoreWeights,
    tiers: TierConfig,
    hotword_k: usize, // default 30
    inject_n: usize,  // default 5
}

impl RetrievalPipeline {
    /// 录音开始
    pub fn select_hotwords(&self, ctx: &ContextSnapshot) -> HotwordSet;
    /// 松手后单阶段（M2）；内部跑步骤 3–8
    pub fn retrieve(
        &self,
        transcript: &Transcript,
        ctx: &ContextSnapshot,
    ) -> RetrievalOutcome;
}

pub struct HotwordSet {
    pub surfaces: Vec<String>,
    pub prompt_suffix: String, // 「以下可能出现的名词：…」
}

pub struct RetrievalOutcome {
    pub hits: Vec<ScoredHit>,
    pub rewrite: RewritePlan,
    pub inject_cards: Vec<EntityCard>,
    pub prompt_block: String,       // 注入 LLM 的词条块
    pub rewritten_preview: String,  // 仅本地替换后的预览
    pub log: Vec<RetrievalLogEntry>,
}
```

### 6.3 与 `smartvoice-asr` 的集成

现有类型（保持兼容，M2 填满字段）：

```rust
// smartvoice-asr
pub struct AsrRequest {
    pub language_hint: Option<String>,
    pub hotwords: Vec<String>,
    pub initial_prompt: Option<String>,
}

pub fn build_initial_prompt(language: Option<&str>, hotwords: &HotwordSet) -> Option<String> {
    // zh: ZH_INITIAL_PROMPT + "\n" + hotwords.prompt_suffix
    // else: hotwords.prompt_suffix only if non-empty
}
```

Engine 在 `begin_dictation` / `finish_dictation` 之间缓存本次 `HotwordSet`，`transcribe` 时：

```rust
AsrRequest {
    language_hint: resolve_language_hint(settings.language.as_deref()),
    hotwords: hotword_set.surfaces.clone(),
    initial_prompt: build_initial_prompt(settings.language.as_deref(), &hotword_set),
}
```

### 6.4 `smartvoice-core` Engine 钩子

```rust
impl Engine {
    /// Press：录音 + 选热词
    pub fn begin_dictation(&mut self) -> Result<(), CoreError>;

    /// Release：停录 → ASR → retrieve → rewrite → optional polish → inject → DB
    pub fn finish_dictation(
        &mut self,
        on_download: impl FnMut(u64, Option<u64>),
    ) -> Result<DictationOutcome, CoreError>;

    // --- M2 新增 ---
    pub fn list_cards(&self, q: CardQuery) -> Result<Vec<EntityCard>, CoreError>;
    pub fn upsert_card(&mut self, card: EntityCard) -> Result<EntityCard, CoreError>;
    pub fn delete_card(&mut self, id: &str) -> Result<(), CoreError>;
    pub fn import_cards_csv(&mut self, csv: &str) -> Result<ImportReport, CoreError>;
    pub fn export_cards_csv(&self) -> Result<String, CoreError>;
    pub fn update_history_text(
        &mut self,
        history_id: &str,
        new_text: &str,
    ) -> Result<Option<CorrectionEvent>, CoreError>;
    pub fn add_term_to_dictionary(
        &mut self,
        surface: &str,
        card_id: Option<&str>,
    ) -> Result<EntityCard, CoreError>;
    pub fn retrieval_debug(
        &self,
        history_id: &str,
    ) -> Result<Vec<RetrievalLogEntry>, CoreError>;
}
```

内部伪代码：

```text
begin_dictation:
  capture.start()
  ctx = context.snapshot()
  self.session_hotwords = kb.select_hotwords(&ctx)
  self.session_ctx = ctx

finish_dictation:
  chunk = capture.stop()
  tr = asr.transcribe(chunk, AsrRequest{..., hotwords: session_hotwords})
  outcome = kb.retrieve(&tr, &session_ctx)
  text = apply_rewrite(tr.text, outcome.rewrite)
  if llm_configured:
    pr = llm.polish(PolishRequest{ transcript: text, cards: outcome.inject_cards, ...})
    text = validate_or_rollback(text, pr.text, outcome.inject_cards)
  injected = inject.insert_text(&text)
  db.insert_history(...); db.insert_retrieval_log(outcome.log)
```

### 6.5 Tauri commands / 前端事件

**新增 commands**（`apps/desktop/src-tauri`）：

| command | 参数 | 返回 |
|---|---|---|
| `list_cards` | `{ search?, project_id?, limit? }` | `EntityCard[]` |
| `upsert_card` | `{ card: EntityCard }` | `EntityCard` |
| `delete_card` | `{ id: string }` | `()` |
| `import_cards_csv` | `{ csv: string }` | `ImportReport` |
| `export_cards_csv` | — | `string` |
| `update_history_text` | `{ history_id, new_text }` | `CorrectionEvent \| null` |
| `add_term_to_dictionary` | `{ surface, card_id? }` | `EntityCard` |
| `retrieval_debug` | `{ history_id }` | `RetrievalLogEntry[]` |

**事件**（沿用 + 扩展 payload）：

| event | payload |
|---|---|
| `dictation-state` | `UiState`；Transcribing 后可带 `last_text`；可选 `applied_cards: string[]` |
| `kb-changed` | `{ reason: "upsert"\|"delete"\|"import"\|"learn" }` — Hub 刷新列表 |

前端 `api.ts` 对应方法：`api.cards()`, `api.upsertCard`, `api.deleteCard`, `api.importCardsCsv`, `api.exportCardsCsv`, `api.updateHistoryText`, `api.addTerm`, `api.retrievalDebug`。

### 6.6 可选 LLM 润色 API

```rust
// smartvoice-llm — 已有 LlmRequest / LlmResponse，M2 明确 Polish 形状

pub struct PolishRequest {
    pub transcript: String,              // 已本地替换后的文本
    pub entity_cards: Vec<EntityCard>, // 中置信注入，≤5
    pub system_prompt: String,           // prompts/polish.md
    pub extra_context: Option<String>,   // 选区/周围文本（可选）
}

pub struct PolishResponse {
    pub text: String,
    pub model: String,
}

impl OpenAiCompatibleBackend {
    pub fn polish(&self, req: &PolishRequest) -> Result<PolishResponse, LlmError>;
}
```

HTTP（实现细节）：

```http
POST {base_url}/chat/completions
Content-Type: application/json

{
  "model": "qwen2.5:3b",
  "temperature": 0.2,
  "messages": [
    { "role": "system", "content": "<polish.md + 参考词条块>" },
    { "role": "user", "content": "<transcript>" }
  ]
}
```

默认 `base_url = http://127.0.0.1:11434/v1`（Ollama）。未配置或请求失败 → 跳过，使用本地替换结果。

---

## 7. 模块间数据流类型表

### EntityCard

| 字段 | 类型 | 说明 |
|---|---|---|
| `id` | `string` (UUID) | 主键 |
| `name` | `string` | 规范写法 |
| `aliases` | `EntityAlias[]` | 含 alias 与 misrecognition |
| `description` | `string` | ≤40 字一句话 |
| `project_tags` | `string[]` | 项目/领域标签 |
| `lang` | `string \| null` | `zh` / `en` / … |
| `links` | `string[]` | 可选 URL |
| `privacy_scope` | `"global"\|"project_only"\|"never_cloud"` | |
| `created_at` / `updated_at` | `i64` | Unix 秒（API 层可带；DB 必有） |

### EntityAlias（Alias）

| 字段 | 类型 | 说明 |
|---|---|---|
| `surface` | `string` | 表面形式 |
| `kind` | `"alias"\|"misrecognition"` | |
| `pinyin_key` | `string \| null` | 归一前拼音（存储）；倒排用归一后键 |
| `source` | `"manual"\|"auto_learn"\|"import"` | |
| `hits` | `u32` | 可选，统计 |

### MatchHit

| 字段 | 类型 | 说明 |
|---|---|---|
| `card_id` | `string` | |
| `surface` | `string` | 命中的表面形式 |
| `match_kind` | `"exact_name"\|"exact_alias"\|"exact_misrec"\|"pinyin"\|"metaphone"` | |
| `match_score` | `f32` | 0–1，匹配本身 |
| `start` / `end` | `usize` | **原始** transcript 字节或字符偏移（实现选定一种并全局一致；推荐 char） |
| `asr_conf` | `f32 \| null` | 区间平均 token 置信 |

### ScoredHit

| 字段 | 类型 | 说明 |
|---|---|---|
| （含 MatchHit 全部） | | |
| `score` | `f32` | 融合分 |
| `ctx_score` | `f32` | 项目匹配 0–1 |
| `kept` | `bool` | 冲突消解后是否保留 |
| `ambiguous` | `bool` | 近分歧义 |
| `tier` | `"high"\|"mid"\|"low"` | |

### RewritePlan

| 字段 | 类型 | 说明 |
|---|---|---|
| `ops` | `RewriteOp[]` | 从右到左应用 |
| `RewriteOp.start/end` | `usize` | 原文字符区间 |
| `RewriteOp.replacement` | `string` | 一般为 `card.name` |
| `RewriteOp.card_id` | `string` | |
| `RewriteOp.score` | `f32` | |

### PolishRequest / PolishResponse

见 §6.6；JSON 与 Rust 字段同名 snake_case。

### CorrectionEvent

| 字段 | 类型 | 说明 |
|---|---|---|
| `id` | `i64 \| null` | DB 自增 |
| `history_id` | `string` | |
| `wrong` | `string` | |
| `right` | `string` | |
| `card_id` | `string \| null` | 关联卡片 |
| `app` | `string \| null` | |
| `project_id` | `string \| null` | |
| `created_at` | `i64` | |
| `status` | `"pending"\|"accepted"\|"rejected"` | |

### RetrievalLogEntry（RetrievalLog）

| 字段 | 类型 | 说明 |
|---|---|---|
| `history_id` | `string` | |
| `phase` | `i32` | M2 固定 `2`（松手定稿）；保留字段以兼容未来流式阶段 1=`1` |
| `card_id` | `string` | |
| `score` | `f32` | |
| `tier` | `string` | |
| `kept` | `bool` | |
| `action` | `"rewrite"\|"inject"\|"drop"\|"ambiguous"` | |
| `surface` | `string` | |
| `start` / `end` | `usize` | |
| `created_at` | `i64` | |

### ContextSnapshot（编排用）

| 字段 | 类型 |
|---|---|
| `app_name` | `string \| null` |
| `window_title` | `string \| null` |
| `cwd_or_repo` | `string \| null` |
| `project_id` | `string \| null` |
| `project_match` | `HashMap<card_id or tag, f32>`（实现可内化） |

---

## 8. 置信度分级与冲突消解

### 8.1 分级（设计默认阈值，可配置）

| 档 | 条件 | 动作 |
|---|---|---|
| **高** | `score ≥ 0.9`，或 `match_kind` 为 exact_name / exact_alias / exact_misrec 且未 ambiguous | 写入 `RewritePlan`，本地替换 |
| **中** | `0.75 ≤ score < 0.9` 且 kept | 不直接改；加入 `inject_cards`（按 score 截断 ≤5） |
| **低** | `score < 0.75` 或未 kept | 丢弃；可累计热词统计 |

`never_cloud` 卡片：若走云端 LLM，只允许进入本地 RewritePlan，**不**进入 inject_cards。

### 8.2 冲突消解

1. 将每个 `ScoredHit` 视为区间 `[start, end)`，权重 = `score`。
2. 按 `end` 排序，DP 求不相交子集最大权（经典带权区间调度）。
3. 对落选但仍与入选区间重叠、且 `|score_a - score_b| < amb_eps`（默认 **0.1**）的命中：入选者标 `ambiguous=true`，**移出** RewritePlan（仍可 inject 供 LLM 参考，或直接 drop——M2 默认：**ambiguous 不本地替换，可 inject**）。

---

## 9. 打分公式与权重

$$
s = w_m \cdot m + w_c \cdot c + w_f \cdot \log(1+h) + w_a \cdot (1-\alpha) - w_l \cdot \ell
$$

| 符号 | 含义 | 默认权重 |
|---|---|---|
| \(m\) | match 分（exact name/alias=1.0, misrec=0.95, pinyin/metaphone=相似度） | \(w_m=0.55\) |
| \(c\) | 项目/上下文匹配 0–1 | \(w_c=0.20\) |
| \(h\) | 近期命中次数 | \(w_f=0.10\) |
| \(\alpha\) | 区间 ASR 平均置信；缺省 1.0 | \(w_a=0.10\) |
| \(\ell\) | 短窗惩罚：长度 2→0.3，3→0.15，≥4→0（模糊命中才计） | \(w_l=0.15\) |

权重放入 `ScoreWeights`，可配置；评测集够后用网格搜索 / 逻辑回归拟合。最终 `score` clamp 到 \([0,1]\)。

---

## 10. 润色 Prompt 模板

系统提示基于仓库 `prompts/polish.md`，检索后追加词条块：

```text
你是 SmartVoice 的本地听写润色助手。用户刚通过语音输入了一段转写文本。

任务：
1. 去掉明显的口头禅与重复，保留原意。
2. 补全中英文标点与合理分段，不要改写事实。
3. 若消息中附带「参考词条」，只用于核对专有名词的规范写法；不要把词条说明写进正文，除非用户明确要求介绍。
4. 不要编造词条里没有、转写里也没有的事实。不确定时保留原文。
5. 中英混说时保持专名原有大小写（如 PilotDeck）。
6. 只输出润色后的文本，不要前言或解释。

[参考词条 — 仅用于核对写法，不是用户原话]
- 通富微电（别名：通富、TFME）：半导体封测公司。
- PilotDeck：用户的项目代号，开源桌面工具。

[规则补充]
1. 若转写中出现与上述词条读音或写法相近的词，统一改为规范写法。
2. 词条与用户语境明显不符时忽略该词条。
```

用户消息：仅放已本地替换后的 `transcript`。

---

## 11. 学习闭环（历史编辑 v1）

```mermaid
flowchart LR
  H[history.refined_text] --> E[用户在 Hub 编辑并保存]
  E --> D[词级对齐 diff<br/>编辑距离回溯]
  D --> C{right 是否像已有卡片?}
  C -->|读音/表面相近| M[记 misrecognition<br/>wrong→right]
  C -->|全新专名| S[生成建议卡片 pending]
  M --> T{同一对 ≥2 次?}
  T -->|是| W[写入 entity_alias kind=misrecognition]
  T -->|否| P[correction_event pending]
  S --> U[用户确认/拒绝]
  U --> KB[(entity_card)]
  W --> KB
  E --> RJ[若撤销了某次替换<br/>rejects++ 降权]
```

API：`update_history_text` → 返回 `CorrectionEvent`；`add_term_to_dictionary(surface)` 一键建卡（name=surface，无 description）。  
**不做** AT-SPI / AX 全局改字监测（后续里程碑）。

学习阈值（设计默认）：同一 `(wrong, right)` 出现 **2** 次 → 自动写入 misrecognition；建议卡片需用户确认。

---

## 12. SQLite schema（SQLCipher）

在现有 `crates/storage/schema/0001_init.sql` 基础上，M2 补强 / 约定如下（加密见 LOCAL_PLAN；库文件 `smartvoice.db`）。

```sql
-- 已有 entity_* / correction_event / retrieval_log 保留，并建议迁移增强：

CREATE TABLE IF NOT EXISTS entity_card (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  description TEXT,
  lang TEXT,
  links TEXT,                    -- JSON 数组
  privacy_scope TEXT DEFAULT 'global',
  created_at INTEGER,
  updated_at INTEGER,
  deleted INTEGER DEFAULT 0
);

CREATE TABLE IF NOT EXISTS entity_alias (
  card_id TEXT REFERENCES entity_card(id),
  surface TEXT NOT NULL,
  kind TEXT NOT NULL,            -- alias | misrecognition
  pinyin_key TEXT,
  source TEXT,                   -- manual | auto_learn | import
  hits INTEGER DEFAULT 0,
  PRIMARY KEY (card_id, surface)
);
CREATE INDEX IF NOT EXISTS idx_alias_pinyin ON entity_alias(pinyin_key);
CREATE INDEX IF NOT EXISTS idx_alias_surface ON entity_alias(surface);

CREATE TABLE IF NOT EXISTS project (
  id TEXT PRIMARY KEY,
  name TEXT,
  match_rules TEXT               -- JSON：app/path/window 规则
);

CREATE TABLE IF NOT EXISTS card_project (
  card_id TEXT,
  project_id TEXT,
  PRIMARY KEY (card_id, project_id)
);

CREATE TABLE IF NOT EXISTS card_embedding (
  card_id TEXT PRIMARY KEY,
  model TEXT,
  vec BLOB
);

CREATE TABLE IF NOT EXISTS correction_event (
  id INTEGER PRIMARY KEY,
  history_id TEXT,
  wrong TEXT,
  right TEXT,
  card_id TEXT,
  app TEXT,
  project_id TEXT,
  created_at INTEGER,
  status TEXT                    -- pending|accepted|rejected
);

-- M2 建议：retrieval_log 增加 tier/action/surface/offsets（可用新 migration）
CREATE TABLE IF NOT EXISTS retrieval_log (
  id INTEGER PRIMARY KEY,
  history_id TEXT,
  phase INTEGER,                 -- M2: 2
  card_id TEXT,
  score REAL,
  tier TEXT,
  kept INTEGER,
  action TEXT,
  surface TEXT,
  start_off INTEGER,
  end_off INTEGER,
  created_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_rlog_history ON retrieval_log(history_id);

-- 文档库仅 Ask anything（M2 听写不用）
CREATE TABLE IF NOT EXISTS kb_document (
  id TEXT PRIMARY KEY, title TEXT, path TEXT, project_id TEXT, updated_at INTEGER
);
CREATE TABLE IF NOT EXISTS kb_chunk (
  id INTEGER PRIMARY KEY, doc_id TEXT, text TEXT, vec BLOB
);
```

`history` 表保持 M1 字段；编辑走 `edits` 表或直接更新 `refined_text` 并写 `correction_event`。

---

## 13. M2 实施顺序

| 序 | 工作项 | 主要 crate | 验收 |
|---|---|---|---|
| M2.1 | 卡片 CRUD + CSV + 拼音键生成 + DB 读写 | `kb`, `storage`, Tauri | Hub 可增删改查、导入导出 |
| M2.2 | MatcherIndex：AC + 拼音倒排；单测 | `kb::matcher` | 固定语料命中率 |
| M2.3 | `select_hotwords` → `AsrRequest`；Engine 接线 | `core`, `asr` | 日志可见 initial_prompt 含词条 |
| M2.4 | `retrieve` + 分级 + 本地 RewritePlan | `kb`, `core` | 无 LLM 时误识被替换 |
| M2.5 | LLM polish + 词条注入 + 输出校验 | `llm`, `core` | 配置 Ollama 后润色；失败回退 |
| M2.6 | 历史编辑学习 + 一键加词 + retrieval_debug UI | `kb::learn`, Hub | 改两次自动写 misrecognition |
| M2.7 | 评测脚本与 term-accuracy 集扩展 | `eval/` | CI 可跑离线指标 |
| 延后 | 流式阶段 1、向量补充、E2E 同步、OS 编辑监测 | — | SenseVoice / M5 |

---

## 14. 评测指标

**测试集**：100–300 条口述句（中/英/中英混合），覆盖 ≥200 个人实体；含同音误识、歧义名、无实体对照；TTS（含 VoxCPM2）+ 可选真人；按项目划分上下文。

| 指标 | 定义 | 目标（设计） |
|---|---|---|
| Entity Accuracy | 规范写法正确的实体数 / 应出现实体数 | 高于「无 KB」基线 |
| 检索 Recall / Precision | 应命中卡片 vs 实际 kept/inject | 记日志可复现 |
| 误替换率 | 高置信本地替换改错的比例 | 尽量低；ambiguous 不替换 |
| 误注入率 | 无关卡片进入 prompt 比例 | 低 |
| 幻觉率 | 润色新增转写与卡片皆无的事实 | ≈0（校验兜底） |
| WER/CER | 相对无 KB | 不应明显变差 |
| KB 路径延迟 | 步骤 1+3…9+11（不含 ASR/LLM） | &lt; 50 ms（设计目标） |
| 学习收敛 | 同一误识第 N 次出现的纠正率 | N=2 后应上升 |

**对照**：无 KB / 仅热词 / 仅本地替换 / 本地替换+LLM /（未来）流式两阶段。

---

## 附录 A. 与仓库现状对齐

| 已有 | M2 动作 |
|---|---|
| `crates/kb` stub（card/matcher/retrieval/learn） | 按本文 API 充实；`RetrievalPipeline::finalize` 作为单阶段入口，`on_stable_fragment` 保留但 M2 Engine 不调用 |
| `AsrRequest.hotwords` / `initial_prompt` | Engine 填入 `HotwordSet` |
| `LlmRequest.entity_cards: Vec<String>` | 可继续传 `prompt_line()`；或升级为结构化后在 backend 格式化 |
| `prompts/polish.md` | 追加词条块即可 |
| `schema/0001_init.sql` entity_* | 加 migration：retrieval_log 扩展列、alias surface 索引 |
| Tauri commands | 增补 §6.5 |

## 附录 B. 边界与防护（摘要）

- 歧义名：上下文 + amb_eps；不确定不本地替换。
- `project_only`：仅项目上下文可检索；`never_cloud` 不进云端 prompt。
- 密码框/黑名单应用：不检索（依赖 context 能力）。
- 热词过多：K=30 截断；误触发高则降权。
- 输出校验失败：回退到本地替换文本（或原始转写，可配置）。

---

*文档版本：M2-algorithm-2026-10-15。旧两阶段流式设计仍可作为未来扩展保留在检索日志 `phase` 字段语义中。*

---

## 附录 C. 实验开关（M2 收尾）

三项功能都在 Hub「高级 / 实验」里单独开关，写入 `settings.json`。**全部关闭时，听写、粘贴和历史文本与 M1 相同**（明文 SQLite、不按置信度改写、不调用润色接口）。

| 设置 | JSON 字段 | 默认 |
|---|---|---|
| 加密本地数据 | `encrypt_local_data` | `false` |
| 按识别置信度加权纠错 | `asr_confidence_weighting` | `false` |
| 启用润色 | `polish_enabled` | `false` |

相关但默认不影响结果的参数：模糊阈值 `asr_fuzzy_threshold=0.75`，低置信上限 `asr_low_conf_below=0.6`，放宽量 `asr_low_conf_fuzzy_delta=0.10`，润色地址 `http://127.0.0.1:11434/v1`，模型 `qwen2.5:3b`，超时 `3` 秒（范围 1–10），温度 `0.2`，模式 `light_polish`（另一档 `entity_spelling` = 只修正专名写法）。

### C.1 数据库加密

- 实现：`rusqlite` 的 `bundled-sqlcipher-vendored-openssl`（macOS arm64 与 CI 不依赖系统 libcrypto）。
- 关闭时不执行 `PRAGMA key`，文件头仍是 `SQLite format 3`。
- 打开：随机 32 字节密钥，十六进制后只写入系统钥匙串（`keyring`：macOS Keychain / Linux secret-service / Windows 凭据管理器）。服务名 `SmartVoice`，账户 `local-db-key`。密钥不进日志、不进错误字符串。
- 迁移：`sqlcipher_export` 到 `smartvoice.db.migrating` → 校验表数量与 `history` 行数、密文文件头 → 原文件改为 `smartvoice.db.bak` → 原子替换 → 再校验 → 删除 `.bak`。任一步失败则还原 `.bak`，库保持原样。
- 关闭加密：同样导出到明文、校验、替换。
- 钥匙串不可用：设置保存失败，界面显示错误，文件保持明文。已加密的文件打不开时不另建明文库覆盖它。

### C.2 按识别置信度加权纠错

- whisper-rs 的 `token_probability()` 对齐到 `Transcript.tokens` 的字符区间（跳过 `[…]` / `<…>`）。
- 打分沿用 §9：`w_a·(1-α)`。开关关闭时 α 视为 1，该项为 0，且不改写文本。
- 开关打开时，区间平均置信度 `< asr_low_conf_below` 的模糊命中，阈值降为 `asr_fuzzy_threshold - asr_low_conf_fuzzy_delta`。精确命中仍替换；模糊命中还要融合分 ≥ 0.75。没有词条时文本不变。

### C.3 润色

- 开关关闭：不访问网络。
- 打开后：`GET {endpoint}/models` 供模型列表与「测试连接」；听写结束 `POST {endpoint}/chat/completions`。
- 模式：`light_polish` 使用 `prompts/polish.md`；`entity_spelling` 只改专名。参考词条块最多 5 条。
- 校验失败、超时或连接失败：回退到润色前文本，听写本身不失败。
- 每条新历史可在 Hub 展开调试：原始转写、改写计划、发出的提示（含注入词条）、模型输出、校验结果、耗时（识别 / 检索 / 润色 / 校验 / 合计）。

### C.4 macOS 手动验证

热键回调仍只上报 keycode，不调用 TSM / `UCKeyTranslate`；转写和粘贴不在 `CGEventTap` 回调里执行。

1. `cargo test -p smartvoice-storage --lib`（会编译 vendored OpenSSL + SQLCipher）。
2. 启动应用，确认「高级 / 实验」三项默认关闭，听写一条，历史与粘贴文本就是转写原文。
3. 打开「加密本地数据」并保存。钥匙串应出现 `SmartVoice` / `local-db-key`。`smartvoice.db` 文件头不再是 `SQLite format 3`，历史仍能读。再关闭开关，文件头恢复明文。若拒绝钥匙串权限，应看到错误且文件仍是明文。
4. 打开「按识别置信度加权纠错」后，调试面板的改写计划 `enabled` 为 true；没有词条时正文不变。
5. 本机起 Ollama 后，填接口，点「测试连接」「获取模型」，再打开「启用润色」。一条历史的调试面板应有提示、模型输出、校验和耗时。把接口改成不可达地址，正文应回退为原文。
