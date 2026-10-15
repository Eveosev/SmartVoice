# SmartVoice M2 — 算法链路与 API 速查

> 完整叙述见 [KB_DESIGN.md](KB_DESIGN.md)。本文只收：**流程图 · 时序图 · 步骤 IO · API 签名 · 数据表**。  
> v1 与签名的差异（`build_initial_prompt` 的参数、kb 自有 `Transcript`、`ln`、同卡重叠）见设计文档附录 C。  
> 延迟均为**设计目标**，非实测。

---

## 1. 端到端流程图

```mermaid
flowchart TD
  S0[热键 Press] --> H[热词 Top-K]
  H --> R[录音 PCM]
  R --> S1[热键 Release]
  S1 --> ASR[whisper.cpp]
  H -.->|initial_prompt + hotwords| ASR
  ASR --> N[归一化]
  N --> G[n-gram 窗口]
  G --> M1[AC 精确]
  G --> M2[拼音模糊]
  M1 --> SC[打分]
  M2 --> SC
  SC --> DIS[冲突消解]
  DIS --> TH{分级}
  TH -->|高≥0.9| REP[本地替换]
  TH -->|中| INJ[注入≤5]
  TH -->|低| DROP[丢弃]
  REP --> LLM{LLM?}
  INJ --> LLM
  LLM -->|是| POL[润色+校验]
  LLM -->|否| OUT[最终文本]
  POL --> OUT
  OUT --> PASTE[inject 粘贴]
  OUT --> LOG[retrieval_log]
  PASTE --> EDIT[历史编辑学习]
  EDIT --> KB[(卡片库)]
  KB --> H
```

## 2. 会话时序图

```mermaid
sequenceDiagram
  actor U as 用户
  participant E as Engine
  participant KB as kb
  participant ASR as asr
  participant LLM as llm
  participant I as inject

  U->>E: Press
  E->>KB: select_hotwords(ctx)
  KB-->>E: HotwordSet
  E->>E: start capture

  U->>E: Release
  E->>ASR: transcribe(+hotwords,prompt)
  ASR-->>E: Transcript
  E->>KB: retrieve(transcript,ctx)
  KB-->>E: RetrievalOutcome
  E->>E: apply RewritePlan
  opt LLM on
    E->>LLM: polish(...)
    LLM-->>E: text
    E->>E: validate
  end
  E->>I: insert_text
  I-->>U: 粘贴成功
```

## 3. 离线索引

```mermaid
flowchart LR
  C[CRUD/CSV/学习] --> L[加载卡片]
  L --> K[拼音+Metaphone 键]
  K --> AC[Aho-Corasick]
  K --> INV[倒排表]
  AC --> IX[MatcherIndex]
  INV --> IX
```

---

## 4. 步骤 0–11 一览

| 步 | 名称 | 输入 | 输出 | 预算 |
|---|---|---|---|---|
| 0 | 建索引 | `Vec<EntityCard>` | `MatcherIndex` | &lt;100 ms / 万卡 |
| 1 | 热词 | `ContextSnapshot` | `HotwordSet` | &lt;3 ms |
| 2 | ASR | `AudioChunk`+`AsrRequest` | `Transcript` | （模型） |
| 3 | 归一化 | `text` | `NormalizedText` | &lt;1 ms |
| 4 | 窗口 | `NormalizedText` | `Vec<Window>` | &lt;2 ms |
| 5 | 匹配 | norm+index | `Vec<MatchHit>` | &lt;13 ms |
| 6 | 打分 | hits+ctx | `Vec<ScoredHit>` | &lt;1 ms |
| 7 | 消解 | scored | scored+kept | &lt;2 ms |
| 8 | 分级 | scored | `RewritePlan`+inject | &lt;0.5 ms |
| 9 | 本地替换 | text+plan | `rewritten` | &lt;1 ms |
| 10 | LLM | `PolishRequest` | `PolishResponse` | （模型） |
| 11 | 校验+插入+日志 | texts+cards | history+log | 校验&lt;2 ms |

KB 路径合计设计目标 **&lt; 50 ms**（不含 ASR/LLM）。

---

## 5. API 签名速查

### 5.1 `smartvoice-kb`

```rust
impl KbStore {
    fn list_cards(&self, q: CardQuery) -> Result<Vec<EntityCard>, KbError>;
    fn get_card(&self, id: &str) -> Result<EntityCard, KbError>;
    fn upsert_card(&self, card: EntityCard) -> Result<EntityCard, KbError>;
    fn delete_card(&self, id: &str) -> Result<(), KbError>;
    fn import_csv(&self, csv: &str) -> Result<ImportReport, KbError>;
    fn export_csv(&self) -> Result<String, KbError>;
    fn rebuild_index(&self) -> Result<Arc<MatcherIndex>, KbError>;
}

impl RetrievalPipeline {
    fn select_hotwords(&self, ctx: &ContextSnapshot) -> HotwordSet;
    fn retrieve(&self, tr: &Transcript, ctx: &ContextSnapshot) -> RetrievalOutcome;
}

impl Matcher {
    fn find_exact(&self, norm: &NormalizedText) -> Vec<MatchHit>;
    fn find_fuzzy(&self, windows: &[Window]) -> Vec<MatchHit>;
    fn score(&self, hits: Vec<MatchHit>, ctx: &ContextSnapshot,
             asr_conf: &[TokenConf], w: &ScoreWeights) -> Vec<ScoredHit>;
    fn resolve_conflicts(&self, scored: Vec<ScoredHit>, amb_eps: f32) -> Vec<ScoredHit>;
    fn tier(&self, scored: &[ScoredHit], cfg: &TierConfig) -> RetrievalOutcome;
}

fn pinyin_key(surface: &str) -> String;
fn normalize_confused(pinyin_key: &str) -> String;
```

### 5.2 ASR 接线

```rust
AsrRequest {
    language_hint: resolve_language_hint(...),
    hotwords: hotword_set.surfaces,
    initial_prompt: build_initial_prompt(lang, &hotword_set),
}
```

### 5.3 Engine 钩子

```rust
begin_dictation()           // + select_hotwords
finish_dictation(...)       // ASR → retrieve → rewrite → polish? → inject
list_cards / upsert_card / delete_card
import_cards_csv / export_cards_csv
update_history_text(id, text) -> Option<CorrectionEvent>
add_term_to_dictionary(surface, card_id?)
retrieval_debug(history_id) -> Vec<RetrievalLogEntry>
```

### 5.4 Tauri commands

```
list_cards, upsert_card, delete_card,
import_cards_csv, export_cards_csv,
update_history_text, add_term_to_dictionary, retrieval_debug
```

事件：`dictation-state`、`kb-changed`。

### 5.5 LLM

```rust
PolishRequest { transcript, entity_cards: Vec<EntityCard>, system_prompt, extra_context }
PolishResponse { text, model }
// POST {base}/chat/completions  OpenAI 兼容
```

---

## 6. 核心 JSON / serde 形状

```json
{
  "EntityCard": {
    "id": "uuid",
    "name": "通富微电",
    "aliases": [
      { "surface": "通富", "kind": "alias", "pinyin_key": "tong fu", "source": "manual", "hits": 0 },
      { "surface": "通付微电", "kind": "misrecognition", "pinyin_key": "tong fu wei dian", "source": "auto_learn", "hits": 2 }
    ],
    "description": "半导体封测公司",
    "project_tags": ["投研"],
    "lang": "zh",
    "links": [],
    "privacy_scope": "global"
  },
  "MatchHit": {
    "card_id": "uuid", "surface": "通付微电", "match_kind": "exact_misrec",
    "match_score": 0.95, "start": 3, "end": 7, "asr_conf": 0.4
  },
  "ScoredHit": {
    "score": 0.93, "ctx_score": 0.8, "kept": true, "ambiguous": false, "tier": "high"
  },
  "RewritePlan": {
    "ops": [{ "start": 3, "end": 7, "replacement": "通富微电", "card_id": "uuid", "score": 0.93 }]
  },
  "HotwordSet": {
    "surfaces": ["通富微电", "PilotDeck"],
    "prompt_suffix": "以下可能出现的名词：通富微电、PilotDeck"
  },
  "RetrievalOutcome": {
    "hits": [], "rewrite": { "ops": [] }, "inject_cards": [],
    "prompt_block": "", "rewritten_preview": "", "log": []
  },
  "CorrectionEvent": {
    "history_id": "…", "wrong": "通付微电", "right": "通富微电",
    "card_id": "uuid", "status": "pending", "created_at": 0
  },
  "RetrievalLogEntry": {
    "history_id": "…", "phase": 2, "card_id": "uuid", "score": 0.93,
    "tier": "high", "kept": true, "action": "rewrite",
    "surface": "通付微电", "start": 3, "end": 7, "created_at": 0
  }
}
```

---

## 7. 分级 · 公式 · 学习

**分级**：高 `≥0.9` 或 exact → 本地替换；中 `[0.75,0.9)` → LLM 注入；低 → 丢弃。  
**冲突**：带权区间调度；分差 `&lt;0.1` → ambiguous，不本地替换。  

$$
s = 0.55m + 0.20c + 0.10\log(1+h) + 0.10(1-\alpha) - 0.15\ell
$$

**学习 v1**：Hub 历史编辑词级 diff；同 `(wrong,right)` ×2 → `misrecognition`；一键加词；无 OS 监测。

---

## 8. M2 实施序（极简）

1. CRUD+CSV+拼音  
2. AC+拼音匹配  
3. 热词→ASR  
4. 检索+本地替换  
5. LLM 注入+校验  
6. 历史学习+debug UI  
7. 评测  

流式阶段 1 / 向量 / E2E 同步 → 延后。
