import { useEffect, useMemo, useState } from "react";
import {
  api,
  listenAskCardInit,
  type AssistMode,
  type AssistTurn,
} from "../../api";
import { bindAsyncUnlisten } from "../../bindAsyncUnlisten";
import { formatError } from "../../format";
import { Button } from "../../ui/Button";
import { Chip } from "../../ui/Chip";
import { Segmented } from "../../ui/Segmented";
import { Select } from "../../ui/Select";

type DiffSpan = { kind: "eq" | "del" | "ins"; text: string };

const QUICK_CHIPS: Record<AssistMode, Array<{ label: string; prompt: string }>> = {
  rewrite: [
    { label: "润色更简洁", prompt: "润色得更简洁自然，去掉冗余表达" },
    { label: "更正式专业", prompt: "改写为更正式、专业的书面表达" },
    { label: "整理成要点", prompt: "将核心信息整理为清晰的条列要点" },
    { label: "修正语法错字", prompt: "仅修正错别字、标点与语病，尽量保留原句结构" },
  ],
  translate: [
    { label: "自然地道", prompt: "翻译得自然地道，符合母语习惯" },
    { label: "保留专业术语", prompt: "准确翻译，保留英文技术术语与专有名词" },
    { label: "商务邮件语气", prompt: "译为礼貌清晰的商务邮件风格" },
  ],
  ask: [
    { label: "总结要点", prompt: "用 3 条以内要点总结核心内容" },
    { label: "解释含义", prompt: "简明解释这段内容的意思和关键背景" },
    { label: "给出建议", prompt: "指出可能的问题并给出改进建议" },
  ],
};

const TARGET_LANGUAGES = [
  { value: "English", label: "English" },
  { value: "中文", label: "中文" },
  { value: "日本語", label: "日本語" },
  { value: "한국어", label: "한국어" },
  { value: "Français", label: "Français" },
  { value: "Deutsch", label: "Deutsch" },
];

function tokenizeForDiff(text: string): string[] {
  return text.match(/[A-Za-z0-9_'-]+|\s+|./gu) ?? [];
}

/** Lightweight LCS token diff capped for responsive rendering on long paragraphs. */
function computeDiff(before: string, after: string): DiffSpan[] {
  if (!before.trim() || !after.trim()) return [];
  const a = tokenizeForDiff(before);
  const b = tokenizeForDiff(after);
  if (a.length * b.length > 90_000) {
    return [
      { kind: "del", text: before },
      { kind: "ins", text: after },
    ];
  }
  const m = a.length;
  const n = b.length;
  const dp: Uint16Array[] = Array.from({ length: m + 1 }, () => new Uint16Array(n + 1));
  for (let i = m - 1; i >= 0; i -= 1) {
    for (let j = n - 1; j >= 0; j -= 1) {
      dp[i][j] = a[i] === b[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
    }
  }
  const raw: DiffSpan[] = [];
  let i = 0;
  let j = 0;
  while (i < m && j < n) {
    if (a[i] === b[j]) {
      raw.push({ kind: "eq", text: a[i] });
      i += 1;
      j += 1;
    } else if (dp[i + 1][j] >= dp[i][j + 1]) {
      raw.push({ kind: "del", text: a[i] });
      i += 1;
    } else {
      raw.push({ kind: "ins", text: b[j] });
      j += 1;
    }
  }
  while (i < m) raw.push({ kind: "del", text: a[i++] });
  while (j < n) raw.push({ kind: "ins", text: b[j++] });

  const merged: DiffSpan[] = [];
  for (const span of raw) {
    const prev = merged[merged.length - 1];
    if (prev && prev.kind === span.kind) {
      prev.text += span.text;
    } else {
      merged.push({ ...span });
    }
  }
  return merged;
}

function normalizeMode(raw?: string | null): AssistMode {
  if (raw === "translate" || raw === "ask") return raw;
  return "rewrite";
}

export function AskCard() {
  const [mode, setMode] = useState<AssistMode>("rewrite");
  const [targetLang, setTargetLang] = useState("English");
  const [selectedText, setSelectedText] = useState("");
  const [sourceOpen, setSourceOpen] = useState(true);
  const [instruction, setInstruction] = useState("");
  const [result, setResult] = useState("");
  const [modelName, setModelName] = useState("");
  const [appliedCards, setAppliedCards] = useState<string[]>([]);
  const [turns, setTurns] = useState<AssistTurn[]>([]);
  const [showDiff, setShowDiff] = useState(true);
  const [busy, setBusy] = useState(false);
  const [recording, setRecording] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [statusNote, setStatusNote] = useState<string | null>(null);

  useEffect(() => {
    const applyInit = (init: { mode?: string; selected_text?: string | null } | null) => {
      if (!init) return;
      setMode(normalizeMode(init.mode));
      if (typeof init.selected_text === "string" && init.selected_text.trim()) {
        setSelectedText(init.selected_text);
        setSourceOpen(true);
      }
      setTurns([]);
      setResult("");
      setAppliedCards([]);
      setError(null);
    };

    void api.takeAskCardInit().then(applyInit);
    return bindAsyncUnlisten(() => listenAskCardInit(applyInit));
  }, []);

  const diffSpans = useMemo(() => {
    if (!showDiff || mode !== "rewrite" || !selectedText.trim() || !result.trim()) return [];
    return computeDiff(selectedText, result);
  }, [showDiff, mode, selectedText, result]);

  const flashNote = (msg: string) => {
    setStatusNote(msg);
    window.setTimeout(() => {
      setStatusNote((prev) => (prev === msg ? null : prev));
    }, 2200);
  };

  const runAssist = async (overrideInstruction?: string) => {
    const inst = (overrideInstruction ?? instruction).trim();
    if (!inst && !selectedText.trim()) {
      setError("请先选中或粘贴原文，或输入你的指令 / 问题。");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const resp = await api.assistRun({
        mode,
        selected_text: selectedText.trim() ? selectedText : null,
        instruction: inst,
        target_language: mode === "translate" ? targetLang : null,
        history: turns,
      });
      setResult(resp.result);
      setModelName(resp.model);
      setAppliedCards(resp.applied_cards);
      setTurns(resp.turns);
      setInstruction("");
      if (selectedText.trim()) {
        setSourceOpen(false);
      }
    } catch (err) {
      setError(formatError(err));
    } finally {
      setBusy(false);
    }
  };

  const toggleVoiceInstruction = async () => {
    setError(null);
    if (!recording) {
      try {
        await api.assistVoiceStart();
        setRecording(true);
      } catch (err) {
        setError(formatError(err));
      }
      return;
    }
    setRecording(false);
    setBusy(true);
    try {
      const spoken = (await api.assistVoiceStop()).trim();
      if (!spoken) {
        flashNote("未检测到语音指令");
      } else {
        setInstruction((prev) => (prev.trim() ? `${prev.trim()} ${spoken}` : spoken));
      }
    } catch (err) {
      setError(formatError(err));
    } finally {
      setBusy(false);
    }
  };

  const captureFromForeground = async () => {
    setError(null);
    try {
      const text = await api.captureSelection();
      if (text && text.trim()) {
        setSelectedText(text);
        setSourceOpen(true);
        setTurns([]);
        flashNote(`已读取 ${text.length} 字`);
      } else {
        flashNote("未读取到选中文本");
      }
    } catch (err) {
      setError(formatError(err));
    }
  };

  const copyResult = async () => {
    if (!result.trim()) return;
    try {
      await navigator.clipboard.writeText(result);
      flashNote("已复制到剪贴板");
    } catch {
      setError("复制到剪贴板失败");
    }
  };

  const replaceSelection = async () => {
    if (!result.trim()) return;
    setError(null);
    try {
      await api.assistReplaceSelection(result);
    } catch (err) {
      setError(formatError(err));
    }
  };

  const resetConversation = () => {
    setTurns([]);
    setResult("");
    setAppliedCards([]);
    setError(null);
    setSourceOpen(true);
  };

  return (
    <main className="ask-shell">
      <header className="ask-top">
        <Segmented
          ariaLabel="操作模式"
          value={mode}
          options={[
            { value: "rewrite", label: "改写" },
            { value: "translate", label: "翻译" },
            { value: "ask", label: "问答" },
          ]}
          onChange={(next) => {
            setMode(next as AssistMode);
            setTurns([]);
          }}
        />
        <div className="ask-top-right">
          {mode === "translate" ? (
            <Select
              ariaLabel="目标语言"
              value={targetLang}
              options={TARGET_LANGUAGES}
              onChange={setTargetLang}
            />
          ) : null}
          <Button onClick={() => void captureFromForeground()} disabled={busy || recording}>
            读取选中
          </Button>
        </div>
      </header>

      <section className="ask-panel">
        <div className="ask-panel-head">
          <span>
            原文上下文{selectedText.trim() ? `（${selectedText.trim().length} 字）` : "（可选）"}
          </span>
          <button
            type="button"
            className="ask-chip"
            onClick={() => setSourceOpen((v) => !v)}
          >
            {sourceOpen ? "收起" : "展开"}
          </button>
        </div>
        {sourceOpen ? (
          <textarea
            className="ask-textarea"
            placeholder="从任意应用选中文本后通过托盘打开，或直接粘贴待改写 / 翻译 / 提问的文本…"
            value={selectedText}
            onChange={(event) => {
              setSelectedText(event.target.value);
              if (turns.length > 0) setTurns([]);
            }}
          />
        ) : null}
      </section>

      <div className="ask-chips" aria-label="快捷指令">
        {QUICK_CHIPS[mode].map((chip) => (
          <button
            key={chip.label}
            type="button"
            className="ask-chip"
            disabled={busy || recording}
            onClick={() => {
              setInstruction(chip.prompt);
              void runAssist(chip.prompt);
            }}
          >
            {chip.label}
          </button>
        ))}
      </div>

      <div className="ask-input-row">
        <Button
          className={recording ? "ask-mic-live" : undefined}
          disabled={busy}
          onClick={() => void toggleVoiceInstruction()}
        >
          {recording ? "停止口述" : "语音指令"}
        </Button>
        <input
          className="ask-input"
          type="text"
          placeholder={
            turns.length > 0
              ? "继续追问或微调（如：再简短一半 / 换成更温和的语气）…"
              : mode === "translate"
                ? "补充翻译要求（留空直接翻译）…"
                : mode === "ask"
                  ? "输入你的问题，按回车发送…"
                  : "输入改写要求（留空默认润色），按回车执行…"
          }
          value={instruction}
          disabled={busy || recording}
          onChange={(event) => setInstruction(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter" && !event.nativeEvent.isComposing) {
              event.preventDefault();
              void runAssist();
            }
          }}
        />
        <Button
          variant="primary"
          disabled={busy || recording}
          onClick={() => void runAssist()}
        >
          {busy ? "生成中…" : "执行"}
        </Button>
      </div>

      {error ? <div className="ask-error">{error}</div> : null}

      <section className="ask-result-box">
        <div className="ask-panel-head">
          <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
            <span>输出结果</span>
            {modelName ? <Chip>{modelName}</Chip> : null}
            {appliedCards.map((name) => (
              <Chip key={name} tone="accent">
                词典：{name}
              </Chip>
            ))}
          </div>
          {mode === "rewrite" && selectedText.trim() && result.trim() ? (
            <button
              type="button"
              className="ask-chip"
              onClick={() => setShowDiff((v) => !v)}
            >
              {showDiff ? "看纯文本" : "对比原文"}
            </button>
          ) : null}
        </div>

        <div className="ask-result-scroll">
          {!result ? (
            <span className="muted">
              {busy
                ? "正在调用已配置的 LLM 处理…"
                : "结果会显示在这里。支持多轮追问微调，完成后可一键替换原选中文本。"}
            </span>
          ) : diffSpans.length > 0 ? (
            <div className="ask-diff">
              {diffSpans.map((span, idx) =>
                span.kind === "del" ? (
                  <del key={idx}>{span.text}</del>
                ) : span.kind === "ins" ? (
                  <ins key={idx}>{span.text}</ins>
                ) : (
                  <span key={idx}>{span.text}</span>
                ),
              )}
            </div>
          ) : (
            result
          )}
        </div>

        {turns.length > 2 ? (
          <div className="ask-history" aria-label="多轮追问记录">
            {turns.slice(0, -1).map((turn, idx) => (
              <div key={idx} className="ask-turn">
                <b>{turn.role === "user" ? "指令" : "上轮"}</b>
                <span>{turn.content.length > 90 ? `${turn.content.slice(0, 90)}…` : turn.content}</span>
              </div>
            ))}
          </div>
        ) : null}
      </section>

      <footer className="ask-footer">
        <div className="ask-footer-left">
          <Button variant="ghost" onClick={resetConversation} disabled={busy || (!result && turns.length === 0)}>
            清空多轮
          </Button>
          {statusNote ? <span className="muted" style={{ fontSize: 12 }}>{statusNote}</span> : null}
        </div>
        <div className="ask-footer-right">
          <Button onClick={() => void copyResult()} disabled={!result.trim() || busy}>
            复制结果
          </Button>
          <Button variant="primary" onClick={() => void replaceSelection()} disabled={!result.trim() || busy}>
            替换原文
          </Button>
        </div>
      </footer>
    </main>
  );
}
